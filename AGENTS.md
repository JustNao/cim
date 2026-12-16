# cim — Architecture & Reference

> **cim** ("Compare Images & Media") is a lossless side-by-side viewer for still
> images, multi-page TIFF sequences and videos, built with `egui`/`eframe`. It targets
> pixel-accurate comparison: native bit depth is preserved, values are readable
> under the cursor, and the same view/timeline can sync across panes. Keep this
> doc in sync when subsystems change.

---

## 1. Build, run, test

- **Platform:** Windows dev; `eframe` (OpenGL via `glow`). Must also run over
  **VNC with no GPU**, so CPU cost / repaint volume / texture-upload size matter.
- **Build:** `cargo build`. `main.rs` sets `windows_subsystem = "windows"` only in
  release, so **debug is a console app** (CLI output visible). `[profile.dev]`
  uses `opt-level = 1` with deps at `opt-level = 3` so decode/render is usable —
  so **measure performance in release**: cim's own per-pixel loops (render, operator
  tail) run several times slower at `-O1`. `[profile.release]` adds `lto = "fat"` +
  `codegen-units = 1` (cross-crate inlining of egui/rayon/std helpers into those
  loops; slower CI builds). Unwinding is kept, so a worker-thread panic stays survivable.
- **Run:** `cargo run -- [FILES|SEQUENCES]...`.
- **Tests:** `cargo test` (inline in `media/*.rs`/`export.rs`/`cli.rs`/`renderer.rs`).
  Fixtures are **generated synthetically** at test time by `src/testutil.rs`
  (multi-page u16 TIFFs, PNG runs, a hand-written 1-bit bilevel-mask TIFF), so the
  suite runs anywhere; the ffmpeg-dependent tests (MP4 encode, video decode — the
  latter share one tiny `testsrc` clip per run, `testutil::test_video`) skip
  gracefully when `ffmpeg` is absent. Each run writes under
  `<temp>/cim_fixtures/<pid>`, and the next run removes folders left there over an
  hour ago. The GPU tests share one device per run (`gpu::test_gpu`, ~80 ms to
  open) and skip without an adapter. The **JPEG 2000** fixtures (`src/testdata/*.jp2`, a few
  hundred bytes) are the one exception to "generated": the tree has a decoder
  only, so there is nothing to write them with — see `src/testdata/README.md`.
- **Proprietary names:** put a `proprietary.yaml` at the crate root (or point
  `CIM_PROPRIETARY` at one) and the build embeds it (§12.2); without one the build is
  generic. CI has none, so its artifacts are generic.
- **CI:** `.github/workflows/build.yml` builds Windows + Linux (glibc 2.28 via
  Debian buster) release artifacts on `v*` tags.
- **Deps (`Cargo.toml`):** `eframe` 0.38 (glow + wgpu, default features off — see the comments there), `wgpu` 30, `image` 0.25 (only the `png`/`jpeg`/`bmp`/`webp`
  features — TIFF and JPEG 2000 have their own decoders), `tiff` 0.11, `rfd` 0.14,
  `serde`/`serde_json`, `directories` 5, `anyhow`, `libloading` 0.8 (runtime load
  of the optional proprietary C++ operators — **no** C++ compiler needed to build
  cim; see `INTEGRATION_CPP.md`), `rust-i18n` 4 (UI translations, §12). Export
  shells out to the **`ffmpeg` CLI**; video (mp4/avi) loading shells out to
  **`ffprobe`/`ffmpeg`** the same way (§3). `hayro-jpeg2000` 0.4 decodes JPEG 2000
  in-process (§3) — pure Rust, no transitive deps, so no C toolchain is needed.
- **Embedded assets** (`assets/`, baked in via `include_bytes!`): `icon.png` (window
  icon) and `cimicons.ttf` (a subset of DejaVu Sans — the Braille block and `⚙` U+2699 — registered in
  `new` as a **fallback** font so glyphs the bundled faces lack — e.g. the `⠿`
  drag-handle grip — render instead of tofu).
- **Translations** (`locales/en.yml`, `locales/fr.yml`) are baked in by the
  `rust_i18n::i18n!` macro in `main.rs` — nothing to ship beside the executable (§12).
- **`help.md` (and `help.fr.md`, used in French) is *not* embedded** — the toolbar's **Help** window reads it from disk
  (beside the executable, else the working dir) so it can be edited or replaced per
  deployment without a rebuild; CI ships it next to the binaries (§12).
- **`.exe` icon (`build.rs`):** on Windows the same `assets/icon.png` is re-encoded
  to a 256×256 `.ico` in `OUT_DIR` and embedded as a Windows resource via
  `winresource` (needs the SDK resource compiler `rc.exe`), so the file/taskbar icon
  matches the runtime window icon. No-op on other targets; Windows-only build-deps
  (`image`, `winresource`).

---

## 2. Source layout

```
src/
  main.rs        Entry point: parse CLI, then launch the eframe window (maximized).
  cli.rs         CLI: --help, shell completion, sequence-token expansion, and
                 directory expansion (a folder arg → one concatenated sequence of
                 its loadable files, alphabetical; `input_for_path` shares it with
                 drops/dialog).
  media/         Data model, split by concern (re-exported from mod.rs):
    mod.rs       FrameData/Samples core (accessors, crop),
                 placeholder_frame.
    source.rs    Media (Still|TiffSeq|FileSeq|ConcatSeq|Video) + SeqCache +
                 DecodeReq: the source kinds behind one interface, length
                 discovery, LRU.
    format.rs    Format (Tiff|Jp2|Raster|Video): the one extension → decoder
                 dispatch, plus LOADABLE_EXTS / VIDEO_EXTS.
    loader.rs    load*/open*/decode* constructors (load_ready: first frame
                 decoded + bounds warmed, for off-thread opens), SeqReader (persistent TIFF
                 decoder), bilevel-mask bit handling.
    video.rs     Video via the ffmpeg CLI: ffprobe metadata (probe_video) and
                 VideoReader (persistent streaming ffmpeg child; §3).
    jp2.rs       JPEG 2000 stills, decoded in-process (§3): the component ->
                 FrameData shape (shape_for), the native-depth decode
                 (decode_jp2), and the **resolution level** a large image is
                 decoded at (budget_px / level_for / relevel + Jp2Cache, which
                 keeps the codestream); EXTS/handles name the formats it claims.
    fastscan.rs  Fast scan (§4): measure a regular page stride from the first
                 two IFDs, then predict + validate + raw-decode page N in O(1)
                 (never trusted unvalidated; falls back to the chain walk).
                 Also the layout-free offset_jump/PageAnchor: pin one page's
                 byte offset so a reload lands back on it (§9).
    render.rs    Tone rendering: cached-LUT render (ToneLut + render_into*_lut /
                 _scaled / _gray_u16 / _cmap), mask/intensity overlay tints, display-bounds.
    stats.rs     Histograms, region stats/bounds, Compute ops (mean/std reductions,
                 add/sub of two frames).
    percentile.rs  The one per-tail percentile histogram scan (rect + fallback),
                 shared by whole-image auto-contrast and region tone.
  imageproc.rs   Runtime loader (libloading) for the proprietary C++ operators
                 (LUT_ALPHA, Boost, DETAILS_ENHANCED); C++ in cpp/ is built
                 separately into three .so, loaded by name (proprietary.yaml's, else
                 the placeholders in imageproc::OPS — imageproc::Op). PaneOps owns a pane's
                 per-operator instances (create/apply/destroy; 16-bit buffers) and
                 the shared render tail render_display; ops_active gates them.
  profiles.rs    Profiles (§12.3): what a profile changes from Basic (Changes:
                 between / apply / rows), pure and unit-tested.
  op_params.rs   Operator construction parameters (§7): the library's Schema
                 (parameters + presets), interned value sets (ParamsRef), a
                 pane's selection (OpParamSel), user presets (op_presets.json).
  cpu.rs         The instance's CPU thread budget (§5.1): splits config.cpu_budget
                 between the decode pool and the rayon pool, and owns the latter.
  decoder.rs     Background decode thread pool (per-sequence persistent readers).
  offsets.rs     Off-UI-thread fast-offset scanner: measures a fast-scannable
                 sequence's page counts on open/reload (§4) without hitching paint.
  renderer.rs    Off-thread tone-render pool: builds the display RGBA (via
                 PaneOps::render_display) for heavy panes so the UI never blocks.
  gpu/           Optional GPU display path (§7.1), **shelved** behind CIM_GPU=1 (§7.2):
    mod.rs         GpuContext (wraps eframe's wgpu device), GpuTex (a texture egui
                   samples directly), toggle resolution + adapter probe.
    tonemap.rs     Resident VRAM sample buffers keyed by FrameData::uid, the
                   uploaded display table, and the compute dispatch.
    tone.wgsl      The u8 / u16 / f32 tone-map kernels.
  thumbs.rs      Off-UI-thread thumbnail renderer for the timeline hover preview
                 (§8.1): one shared worker + the capacity-LRU ThumbCache.
  proprietary.rs Names kept out of the source (§12.2): DAI rotation columns and
                 the operators' names / libraries / symbols, from a git-ignored
                 proprietary.yaml — embedded at build, or read beside the exe.
  dai.rs         Auxiliary per-image information (DAI, §9.1): the csv / yaml found
                 beside a media's files — name matching, the typed Table/Value model,
                 file→row Binding, and the DaiLoader worker thread.
  watcher.rs     Off-UI-thread source-file signer for the auto-reload watch
                 (sign_paths / FileWatcher, §9) — file I/O off the paint path.
  worker.rs      KeyedWorker: one thread answering keyed requests (a pane id,
                 or pane + job), newest wins (generation-stamped), urgent jobs
                 to the front, cancelled / superseded queued jobs never run —
                 behind the offset scanner, the watcher, the DAI loader and
                 the Compute worker.
  debug.rs       Opt-in pipeline profiler (CIM_DEBUG=1): per-stage timing rings.
  tone.rs        The display-bounds maths shared by the live view and the export
                 (§10's parity rule, made structural): frame_bounds,
                 stretch, uses_colormap, synced_index. Borrows only a frame plus
                 plain parameters, so both sides can call it without either's state.
  view.rs        ViewTransform: zoom/pan/fit math (screen <-> image space).
  palette.rs     Colour palettes (viridis/turbo/diverging) for the Colormap tone.
  curve.rs       Curve: the piecewise-linear tone curve (value -> 0..=255 level)
                 every render maps through; `Curve::linear(lo, hi)` is the
                 classic window. Fixed capacity (16 points) so it stays `Copy`.
  histo.rs       The histogram / LUT editor maths (§9): LevelHist (one bin per
                 value on integer frames, 4096 on floats, NaN/±∞ excluded),
                 Axis + value_to_x (the one value→pixel map, never divides by an
                 empty span), plot columns, peak/spike, the 8-bit output
                 histogram, curve presets, number formatting. Pure, unit-tested.
  settings.rs    Config, keybindings, ContrastMode/ToneOptions; JSON persist.
  surface.rs     The Surface Compute pane's maths (§9 "Surface"), pure and
                 unit-tested: SurfaceOpts (+ its view-command token), the block-mean
                 Grid (auto_factor / CELL_CAP), tone_cells (heights + base colours
                 through the source's Curve), the orthographic Projector,
                 back-to-front cell_order, build_mesh (shaded quads),
                 pick, drape (the stats zone over the surface).
  fft.rs         The FFT Compute mode's maths (§9 "FFT"), pure and unit-tested:
                 a forward DFT Plan (radix-2, Bluestein's chirp-z for any other
                 length; f64), the 2D transform (rows then columns, rayon) and
                 fft_frame (centred spectrum of the frame's intensity, as
                 an FftView: log10(1+|F|), arg F, or domain colouring).
  export.rs      Export engine: ExportPlan composition + ffmpeg Encoder.
  raster.rs      CPU rasteriser for tessellated egui output (ClippedPrimitives:
                 filled triangles, top-left rule, font-atlas texture, src-over
                 in paint order, banded over rayon) — how the export draws a
                 Surface pane from the shapes the pane paints (§10).
  testutil.rs    #[cfg(test)] synthetic fixture generators (multi-page TIFF, PNG
                 runs, bilevel-mask TIFF) so fixture-driven tests run anywhere.
  app/           The CimApp type (egui App), split by concern:
    mod.rs       State struct + sub-structs (Export/Playback/StatusLine/
                 RegionSel/LineSel/PaneTex/Watch/Deferred), consts, new(),
                 per-pane state resolution, the update loop (tick / draw_modals /
                 apply_deferred).
    lifecycle.rs Open (Preload: background, parallel) / add / remove / reload
                 media; view-state replay + "View cmd".
    workers.rs   Workers: the background pools + their in-flight bookkeeping,
                 and forget_pane (the one teardown for a closed/changed pane).
    compute.rs   Compute panes: reduce/add/sub/FFT (add/sub/FFT as a generated,
                 cache-pooled sequence), source graph (chaining +
                 cycle guard), recompute/auto-refresh; the Compute worker's
                 jobs (JobKey / ComputeJob / run_compute) and drain_compute.
    surface.rs   The Surface pane's state (SurfaceView: options,
                 grid / cells / mesh caches) and drive_surfaces (which source
                 frame; levels 1–2 built off-thread by build_surface on
                 the Compute worker); surface_hover (the probe as the shared
                 cursor).
    dai.rs       A pane's DAI: request on open/reload, apply on landing, and the
                 camera rotation it adds (dai_rotation / dai_rotation_track).
    dai_panel/   The DAI window: state and layout (mod.rs), the column list and the
                 rotation-column picker (columns.rs), the lanes (graph.rs), the
                 table and dai_jump (table.rs), the filter side (filter_ui.rs).
    dai_filter.rs The DAI filter: a condition per pinned column, the frames
                 passing them (Pass, computed on a worker), which pane's apply.
    watch.rs     Auto-reload file watching (poll_watches / rebaseline_watch):
                 rate-limited requests + the debounce, signing done off-thread.
    decode.rs    Decode plumbing, cache-budget eviction, lock-step texture
                 staging/commit (refresh_textures/stage/pane_texture).
    input.rs     apply_action (keybindings), advance_playback, handle_input.
    overlay.rs   The image-only fullscreen window over the app's while the UI is
                 hidden (`Action::ToggleChrome`): opened hidden, revealed once drawn.
    native_window.rs  A tool window as an OS window of its own (the DAI and Probe windows').
    platform/    What the app asks of the system's windows beyond winit, one face for
                 all (`root_window`, `find_window`, `set_cloak`, `set_owner`,
                 `square_frame`, `reveal`): win32.rs (every Win32 call, declared
                 once), x11.rs (transient-for); nothing elsewhere.
    dock.rs      Panels moved into the view: PanelKind, the cell layout around the
                 panes, the docked drawing, the windows' move/close buttons (§18).
    side_dock.rs Windows docked on a side of the view, beside the panes: Ctrl-drag,
                 the sides' layout and drop target (pure, tested), seams (§18).
    util.rs      Small helpers (remap_move / the live drag-to-reorder pieces:
                 preview_slot, glide_to, shapes_mark + shift_shapes / wheel
                 input / ellipsize).
    canvas/      Central image area, split by feature:
      mod.rs         Layout core: draw_central, draw_pane, grid, reorder, export
                     crop overlay.
      chrome.rs      Per-pane header/footer/error text, shared-cursor square.
      lens.rs        Magnifying glass (lens over every pane at the cursor).
      transform.rs   Rotation-aware image<->screen math + region selection +
                     angle/paint helpers.
      ab.rs          A/B wipe view.
      options_popup.rs  The global Transformations panel (draw_tone_options — the place
                     to add a tone knob).
      op_params_panel.rs  The operator-parameters panel docked beside it (§7).
      hist_lut.rs    The panel's Histogram section + the docked LUT editor (§9).
      region_stats.rs   Right-drag stats zone: input, outline, Local brackets, the
                        zone's extent row in the Probe panel.
      probe_graph.rs    The Probe panel's Frame graph (every probe of the selected
                        one's kind: values, histograms, profiles) and the legend
                        every Probe graph shares (click: hide / show a media).
      compare.rs        The media-comparison table + line plot (the Probe panel's
                        graphs).
      line_profile.rs   Shift+right-drag profile line overlay.
      compute_ui.rs     In-pane Compute controls (mode + sources form, status line).
      surface_ui.rs     A computed Surface pane: painting (plate, value axis,
                        mesh, labels, draped zone, probe), orbit indicator, HUD,
                        camera input.
    preview.rs   Timeline hover preview: which pane/frame, the substituted tone,
                 the cold-frame dwell policy, and the box above the scrubber (§8.1).
    panels/      The toolbar and Debug window (mod.rs), frame_bar.rs (transport,
                 loop, readout, scrubber), view_cmd.rs, manager.rs (drag the ⠿
                 handle to reorder rows, live: §9), settings.rs (+ shortcuts),
                 profiles.rs (the Profiles side panel).
    profile.rs   The Line-profile plot window.
    profiles.rs  Profiles (§12.3): Basic (basic_visual), applying a slot to the
                 selected media, the default a media opens with, new / update /
                 delete. The panel is panels/profiles.rs.
    stats.rs     The statistics a pane shows of its frame (zone stats, zone and frame
                 histograms, Bits), computed on the stats worker (§9).
    widgets.rs   The app's small shared widgets: painted icon buttons (close, move,
                 pop-out, reset, trash…), segmented / lin_log, caption (§18).
    theme.rs     The app's colours in one place: chrome (bars, ACCENT, text), the marks
                 that mean one thing everywhere (media_color, the probes' orange, the
                 line's amber, the playhead), WARN, MUTED and the plots' theme (§18).
    reorder.rs   What every live drag-to-reorder shows: one open-slot tint and one
                 held outline, and the grid's slot picker (grid_drag) (§9).
    rail.rs      The tool rail: the icon strip that slides in at the left edge, and
                 the tool a left-drag on an image uses (§18).
    probe.rs     The Probe panel: one window for a pixel, the zone or the line,
                 its Frame / Over time tabs and the media table (§9).
    measure.rs   The Probe panel's Over time tab: a probe's statistic plotted
                 over the timeline (zone, pixel, or the samples along the line).
    probes.rs    Kept probes (§9): every zone / line / pin drawn, numbered
                 (ProbeList, synced with the stats zone and the line), their
                 outlines and tags on the images, their style (probe_style) and
                 the right-click menu (Rename / Hide / Remove; the zone's LUT).
    pipette.rs   The Pipette tool and its rows in the Probe panel: a probe round a pixel,
                 following the cursor or pinned as the stats zone (§9).
    toggle.rs    The dim-blue toggle button: Loop, Step, Flip, Scale… (§18).
    plot_zoom.rs The x-axis zoom of the comparison plots (the Probe panel's
                 three plots, the DAI graph's frames): `Gestures` for an anchor
                 (Follow) and turning the pan off (§9).
    export_ui.rs Export panel UI + building ExportPlan from live app state;
                 the Command / Import settings round trip (export_command,
                 apply_export_args).
    headless/    Windowless export (`cim … --export OUT`): the app on a bare
                 egui::Context, driven through the same `CimApp::frame` (mod.rs);
                 tests.rs is the headless suite.
    help.rs      The Help window: loads the **external** `help.md` and renders a
                 small Markdown subset (§12).
```

`CimApp`'s methods live in sibling `impl` blocks marked `pub(super)`; shared types
(`Mode`, `Pane`, the field sub-structs, consts) and free helpers live in
`app/mod.rs`, reached via `use super::*` (canvas submodules use `crate::app::*`,
being one level deeper). Many CimApp fields are grouped into sub-structs —
`self.export.*`, `self.playback.*`, `self.status`, `self.region_sel` /
`self.line_sel`, and per-pane `pane.tex` (a `PaneTex` owning the commit swap) /
`pane.watch` (a `Watch`).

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

### `Media` = `Still | TiffSeq | FileSeq | ConcatSeq | Video | Computed`
Unified interface: `name`, `size`, `frame_count`, `hi_depth`; `resident(idx)` /
`insert(idx, frame)`; `decode_job(idx) -> Option<DecodeReq>` (how the pool decodes:
`Tiff { file, page, path }` seeks in a persistent reader keyed by `(pane id,
file)`, `File(path)` decodes a standalone still); lazy length `at_end()` /
`frontier_ended()`; cache budget `resident_bytes()` / `touch` / `evict` /
`resident_frames()`. `Media::still(name, frame)` wraps an in-memory frame (a Mean/Median/Std
Compute result); `Media::computed(name, size, len)` is an empty **generated sequence**
(an Add/Sub Compute result, §9).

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

---

## 5. Background decode pool (`decoder.rs`)

- `BackgroundDecoder::new(threads)` shares one `mpsc` job queue behind a `Mutex`
  (locked only for the hand-off). The thread count is `CimApp::resolve_decode_threads`
  — this pool's share of the **CPU budget** (§5.1). A budget change is **live-applied**
  in `update` by rebuilding the pool (and clearing `inflight`, since jobs queued on the
  old pool won't land on the new one — they re-request; persistent readers reopen on
  demand).
- **Jobs addressed by stable pane `id`**, not Vec index, so results land after
  reorder/close.
- **Persistent readers.** A **TIFF** file has a small **pool** of `SeqReader`s
  (`tiff: HashMap<(pane id, file), Arc<TiffPool>>`): a job takes the most recently used
  idle one, or opens another when every one is busy, and puts it back when done (a reader
  whose decode failed is dropped). So **the pages of one file decode in parallel** on the
  workers that would otherwise serve other sequences — no thread added, never more readers
  than workers — and they share the file's `PageTable`, so each re-bases onto pages another
  found. Before, a single multi-page TIFF decoded one page at a time on one reader, which
  capped playback at 1 ÷ (read + decode) — ~40 Hz on 25 ms LZW pages — and the decode timer,
  started before the job's turn, read the queueing as decode time (110 ms against 30 ms at
  120 fps). `one_file_s_pages_decode_on_several_readers` pins the result against one walking
  reader. A **video** keeps one reader, `readers: HashMap<(pane id, 0), Arc<Slot>>`, a `Slot`
  holding its `VideoReader` (a streaming ffmpeg child can't be shared or cloned cheaply),
  served **in queue order**: a job takes a **ticket** while still holding the queue lock
  (`take_ticket`, after the epoch check, so ticket order *is* queue order) and waits for that
  number (`Slot::wait_turn`, a `Condvar`); the `Held` guard passes the reader on when
  dropped, however the job ends. A plain mutex guaranteed no order:
  on Windows one worker re-won a video's reader through a run of later frames while the
  worker holding the frame playback waited on starved, and that frame then lay behind
  the stream and cost a seek — measured on a 4K GOP-40 clip with 4 workers and 6 frames
  queued, 120 frames took **44 s** with 0.6–2.6 s stalls every few frames, against
  **2.7 s** in order. `forget(id)` drops all of a pane's readers (killing a video's
  ffmpeg child via `Drop`; a TIFF reader in use goes back to an unreachable pool). A
  `File` job has no persistent reader and takes no ticket.
  A video job's `elapsed` is timed from its turn, not its wait, so the latency EMA below
  measures decode rather than queueing.
- **Frontier probes run on their own thread and file handles** (`spawn_probe_thread`):
  `request` routes every `DecodeReq::Tiff { probe: true }` there instead of the
  ticket queue. One thread owning one `SeqReader` per `(pane id, file)` (no tickets
  needed); `forget` reaches it as an in-order `ProbeMsg::Forget`; the epoch check is
  shared. Why: "Load offsets" keeps ~`FRONTIER_PROBES` probes queued per update, each a
  small scattered read — one round trip on a network mount — and in the shared ticket
  queue every playback frame waited behind them (25 fps media playing at ~13 Hz on an
  SMB mount while discovering). The two readers share the file's `PageTable` (§3
  `SeqReader`), so after discovery a far decode re-bases instead of walking.
- `request` enqueues; `drain()` collects finished `Done` non-blocking each update.
  `Done.result: Result<Decoded>` — `Decoded::Frame` a decoded frame, `Decoded::Exists`
  a **metadata-only** frontier probe hit (`DecodeReq::Tiff { probe: true }`, page exists
  but not decoded — §4), `Decoded::End` past-end, `Err` failure.
- App side (`app/decode.rs`, state in `app/workers.rs`): `work.inflight: HashSet<(id,
  frame)>` dedupes both `request` and `probe`; `pump_decoder` drains (insert + `touch`, or
  `note_frontier` for a probe hit, or `frontier_ended`, or set pane `error`).
- **Bounds computed on the worker.** A decode request carries the whole-frame bounds the
  pane will render with (`bounds_hint`: its clip percentile, or `None` when a region or the
  Control's shared clip supplies them); the worker computes them after decoding, so they
  are memoized in the frame before it lands and `stage` never scans it on the UI thread.
- **Shown frame first.** Pages of one file decode in queue order, so `ensure_lookahead`
  queues the shown frame (when not resident) before the next page.
- **Playback prefetch (`prefetch_playback`).** While playing, each on-screen pane (plus
  the loop-driving pane) pre-decodes the next `PLAY_PREFETCH` (3) frames along the loop window
  (same walk as `advance_playback`; wraps when looping), so playback overlaps decode with
  display instead of stalling on decode latency at a not-yet-resident frame — the win grows
  with pane count, since the lock-step commit waits for the slowest pane. Requests dedupe
  via `inflight` and never go past the known length (frontier discovery stays with
  `ensure_lookahead`), so re-running it every update is cheap.
  - **Fair dispatch:** each pane's next-frame list is flattened **round-robin by
    distance** (`interleave_prefetch` — every pane's `+1`, then every pane's `+2`, …), so
    one pane's whole burst can't front-load the single decode queue and starve the pane
    that gates the commit.
  - **Adaptive depth:** `prefetch_depth` is the **lead** a frame needs — asked for one
    decode latency (`decode_ema_secs`, an always-on EMA kept in `pump_decoder`) before it
    is due, i.e. `latency ÷ interval` frames ahead, + 1 — stretched by `panes ÷ workers`
    when the panes outnumber the workers, between `PLAY_PREFETCH` (3) and `PREFETCH_CAP`
    (12). It used to divide by the workers, which left a single pane 3 frames ahead of a
    30 ms decode at 120 fps (it needs ~4.6) even once its pages could decode in parallel.

### 5.1 CPU thread budget (`cpu.rs`)

`Config.cpu_budget` is the **total** worker threads this instance may run across the
two *shared* pools, split by `cpu::split(n) -> (decode, rayon)`: decode takes a
quarter, floored at 2 and capped at 8 (decoding is as much I/O as CPU, and on a shared
mount extra readers crowd out other users); rayon takes the rest. Default **16**
(→ 4 + 12), slider range `cpu::MIN` 4 … `cpu::MAX` 64. Because it is a *total*, the
number in Settings is the number of threads the instance actually runs — the point of
the setting on a shared host. Live-applied, so a user can raise it for one heavy export
and drop it back without restarting.

**Per-pane render workers sit outside the budget** (one per open pane, §7): each is
idle unless its pane re-renders, and tying them to the budget would make opening a pane
silently slow decoding.

**Why it exists.** Rayon's *global* pool sizes itself to the machine, so before this a
64-core host gave one instance 64 threads no matter how the rest was capped — the
parallel render / composite / scans (§7, §14, `media`) all ran on it. `cpu::install(f)`
runs `f` on the budgeted pool instead; rayon resolves nested parallelism against the
pool the caller is in, so **install at thread boundaries, not at `par_iter` call
sites** — the wrapper then covers parallel calls added later, which is what stops the
cap leaking. Current install points: the render worker's per-job body (`renderer.rs`),
the export composer (`export_ui::run_export`), the stats worker's jobs (`app::stats::run`),
and the UI thread's two parallel entry points (the synchronous `stage` render,
`own_tone_curve`). The UI thread can't be wrapped wholesale — `install` runs its
closure *on a pool thread*, and eframe needs the main thread for GL.

`set_budget` swaps an `Arc<ThreadPool>` behind an `RwLock`; `install` clones the `Arc`
and **releases the lock before running**, so a resize can't deadlock against a long
render, and a replaced pool lives until its last in-flight job finishes. Sizing helpers
that read `rayon::current_num_threads` (`media::scan_band`) see the budgeted count
inside `install`, so they adapt on their own.

Replaces the old `decode_threads` knob, which capped only the decode pool. An old
config's `decode_threads` is an unknown field and simply ignored, so an instance that
had capped it comes back at the default budget.

---

## 6. Cache memory budget / LRU (`app/decode.rs::enforce_cache_budget`)

Frames are held at native bit depth and never freed by decode alone. Guard:

- `CimApp::cache_budget_bytes()` = `config.cache_budget_mb` (**default 1.5 GiB**,
  adjustable via the **Frame cache** slider in Settings, 128 MiB–32 GiB).
- `clock` increments each update; frames are `touch`ed on decode and on display →
  LRU recency. When `resident_bytes()` exceeds budget, evict the oldest frames that
  are **not currently shown** (each pane's `frame_disp(i)` is protected) until under.
  Eviction is **incremental**: each `SeqCache` keeps its resident frames in a
  recency-ordered `BTreeSet` (maintained in O(log n) by `insert`/`touch`/`evict`), and
  the budget merges per-pane `lru_evictable` peeks to pop the globally oldest — so it
  never scans/sorts the thousands of known-but-non-resident slots each over-budget tick
  (the steady-state during multi-sequence playback at the cache ceiling). The per-update
  residency queries are O(resident) or better too: `resident_count` is the LRU set's size, and
  `resident_extent` (global statistics) and `resident_runs` (the scrubber's shading) are
  memoized on a `residency` counter that insert / evict bump.
- **Bulk loads (`Pane.eager: Eager` = `Off | Full | Offsets`), driven by
  `drive_eager`:**
  - **"Load all"** (`Eager::Full`) decodes every known frame and drives the frontier
    to the end. When it exceeds the budget, `enforce_cache_budget` **downgrades it to
    `Eager::Offsets`** (sets `load_cache_exhausted`) rather than stopping — so length
    discovery **continues with metadata-only probes (headers alone)** while eviction
    keeps memory bounded. Decoding just stops adding frames the cache can't hold.
    - **Fast-forward stride** (`Playback::stride`: the user's `fast_forward` while the
      frame bar's **Step** toggle is on, else 1 — `step_on`, so it switches off and back
      without retyping; editing the value turns it on): decode only **1 of every `fast_forward` frames**; the `ff-1` between are
      **skimmed by a header probe** (`probe`, never decoded) — to skim a huge sequence
      fast and low-memory. Applies to **both**: "Load all" (`(0..known).step_by(ff)` +
      a probed frontier) *and* **playback** (§8 — `advance_playback` steps by `ff`;
      `prefetch_playback` strides to match; `ensure_lookahead` probes the frontier when
      `ff > 1` so the jumped-over frames aren't decoded). Viewing/landing on a frame
      still decodes it on demand (`stage`); `1` = every frame (unchanged). For an
      instant skim of an *undiscovered* sequence, run **Load offsets** first so the
      length is known and playback can jump freely.
  - **"Load offsets"** (`Eager::Offsets`) drives the frontier to the true end with
    **probes only** (no pixel decode, no cache pressure) — enough to complete the
    timeline / export range.
  - A **Stop** button (frame bar / export panel, shown while `decoding_all`) cancels
    either via `stop_load`.
- Stills never evict. A generated Compute sequence (§9) evicts like any sequence —
  its frames are recomputed on demand when shown again. Export decodes through its own `SeqReader`, so it's unaffected —
  but an **export-initiated "Load all"** that hits the budget raises a modal warning
  on completion (`warn_popup`) that not the whole sequence is resident (`§10`).

---

## 7. Rendering pipeline (native samples → texture)

**Staged, lock-step textures.** `app/decode.rs::refresh_textures(ctx)` (run once per
update, after state settles, just before drawing) brings **every on-screen pane**
(`displayed_indices`) up to date and flips them to their new frame **together**. For
each pane it computes a `stage_target` (the frame to show — the shared frame, or the
in-flight playback prefetch, or the pane's own when unsynced) and calls `stage`, which
renders that frame among the pane's **staged** textures (`PaneTex.staged`) *without
disturbing the shown `front`* — synchronously for a cheap frame (render **only when stale**:
a texture of the same **`TexKey`** — frame, tone signature, step — on screen or staged is
reused, including one `render_ahead` rendered earlier, §7.4), or off-thread for a heavy one
(staged via `pump_render`). Only when **all** shown panes report ready does the commit loop
move each pane's staged texture of exactly that key to `front` (the spent front goes back
among the staged, stamped with the update it left the screen, `CachedTex::retired`; later
renders write into its handle rather than allocating — `PaneTex::spare` hands out only a
texture nothing wants, as of this update *or* the last, **and off screen for
`TEXTURE_REUSE_AFTER` (3) updates**, oldest first, else the caller allocates; `trim` keeps the
most recently retired `SPARE_TEXTURES` (3, within `SPARE_BYTES` = 64 MiB per pane) as that
rotation). **Why the age rule:** a driver that queues frames ahead — or a VNC server reading
the last one back — may still be drawing from a texture shown a frame ago, and a write into it
then *waits* for that. Measured: paint ~12 ms after an update that uploaded barely 2 MiB,
~4 ms after one that uploaded nothing. Freeing a texture still in use is deferred by the
driver, so allocating fresh never stalls. **And the write updates the storage in place**
(`decode::write_texture`, also used by the region cache): a same-size write goes to egui as a
*partial* update at the origin, which egui_glow uploads with `glTexSubImage2D`, where `set`
would make it `glTexImage2D` — discarding and reallocating the storage on every write, which
still cost ~10 ms a paint for a steady 2.3 MiB after the age rule
(`a_same_size_write_updates_the_texture_in_place`). `pane_texture(idx)` (read by drawing) returns
the committed `front`, falling back to a staged one only before the first commit so a pane
isn't blank while its siblings load. **No spinner:** a pane holds
its last committed frame until the group flips. The single-pane render pipeline: bounds →
`render_lut(lo, hi, Region::whole(size, step), lut, &mut pixels)` — rendered straight
into egui's `Color32` (`RgbaSink`), no conversion pass → texture `set`/`load`.

**Display-resolution staging (minified panes).** The synchronous LUT render is done at a
**nearest-decimation** `step` (`Region::whole`) so a minified pane doesn't render, copy
and upload far more pixels than the screen can show — the dominant CPU cost when several
sequences play in a grid over VNC / software GL, where the texture upload is a plain memcpy.
`stage_step` picks `step` from the pane's **physical** scale `zoom × pixels_per_point`
(so OS DPI and the UI-scale zoom count): `1` (full resolution) for any physical scale ≥ 1,
rising to 2, 3, … as the pane shrinks further. Because the whole ≥1× range **and its
neighbourhood** (down to 0.5× at `ppp = 1`) stay at `step 1`, **crossing 1× never changes
what's on screen** — the same full-resolution texture is reused. Decimation only *drops*
whole samples (never blends), so each texel is still a true source value and the
pixel-accuracy invariant holds; the value-under-cursor readout reads native `FrameData`, not
the texture, so it is unaffected. `step` is part of the texture identity
(`CachedTex.step`, alongside `(shown, sig)`) so a zoom change that alters it re-renders and
re-commits. `want_step` forces `step 1` for a **heavy** proprietary-operator pane —
decimating an operator's input would change its output and thrash the size-keyed instances —
so those (and overlays, and the export path) always render full-resolution. (**Adaptive
rendering** deliberately relaxes the operator rule — see §7.1.)

**Zoom is not the only floor: the texture must fit the backend.** A texture side is capped
by the driver (`GL_MAX_TEXTURE_SIZE`, reported by egui as `InputState::max_texture_side` —
**16384** on the software GL a VNC session runs on, and it is *not* a number this app sets).
`want_step` therefore also takes `texture_fit_step` = `ceil(max(w,h) / max_side)`, so an
image wider than the limit is decimated however far it is zoomed in. Without it a 25000²
satellite tile at `zoom ≥ 1` asked egui for a 25000² texture and `egui_glow`'s upload
`assert!` **took the process down** — and it did so on *load*, since a pane's view starts at
`zoom 1.0` with `needs_fit`, and the fit is applied in `draw_pane`, i.e. *after*
`refresh_textures`. So `refresh_textures` now **skips a pane whose view hasn't been fitted
yet** (requesting a repaint, since an idle app asks for none): every displayed pane is drawn
and therefore fitted, so it costs one frame and stages at the fitted zoom instead of
full-resolution.

Two consequences worth stating. The pane is then **magnified from a decimated texture** at
1:1 — every texel is still a true sample (§7's rule holds, and the readout reads
`FrameData`), but you are no longer seeing *every* sample; that is inherent to holding a
whole image in one texture, and the fix for it is region-of-interest staging — which is
exactly what the **Adaptive rendering** mode (on by default) does (§7.1). And such a render is
still large in absolute terms (a 25000² image at `step 2` is a 12500² texture), so it
goes **off-thread** like any other big render — the `bulk` gate counts output texels and
no longer demands `step == 1`.

Where it *can't* decimate — a heavy operator pane, which must stay at `step 1` — `stage`
refuses the upload and reports it on the pane via **`Pane.tex_error`**, drawn by
`draw_pane_error` like a decode error. It is deliberately **not** `Pane.error`: `stage`
recomputes it ahead of its early-outs every frame, so it clears itself as soon as the pane
can be drawn again (zoomed out, operators switched off), whereas `error` latches until a
fresh frame decodes. `upload_tex` and `prepare_overlay` are guarded too — an overlay is
never decimated (it must line up 1:1 with the base image), so one past the limit is simply
not drawn, the same silent skip as a size mismatch.

*Commit gotcha:* the commit flips a pane **only to the staged texture of exactly the target
key** — the staged set also holds the spent previous frame and frames rendered ahead, and
flipping to any of those (an idle repaint swapping the old texture back, or a frame rendered
under a tone since changed) would make the image jump.

### 7.1 Adaptive rendering (viewport regions) — `app/roi.rs`

The **Adaptive rendering** setting (`Config.adaptive_render`, **on by default**; off
restores the classic whole-image path byte for byte) is the region-of-interest staging §7 promises. Its
target is **frame rate while playing a zoomed-in sequence**: the classic path re-renders and
re-uploads the whole image every frame even when a few percent is on screen, and for the
sizes this tool compares (~1000–4000 px) that is the frame-rate ceiling. Two layers per pane:

- **Base**: the whole-image `PaneTex` texture, capped at **`BASE_MAX` (256)** while the
  region path is active. It is deliberately tiny because it is **fully occluded** — a region
  always spans at least the visible rect, and `visible_span` uses the *rotated* AABB, so even
  a turned pane is covered. Its remaining jobs are the pane's geometry/identity (`disp_size`,
  `CachedTex`) and the letterbox around an edge-clamped image. It re-renders every frame of a
  playing sequence, which is why the cap is aggressive: at 512 an invisible base was still 43%
  of a 1000² pane's budget, enough to keep the mode below its own engagement threshold.
- **Region**: one view-centred sub-rect at the zoom band's step, painted over the base
  (`paint_region`, between base and overlay).

**Engagement is a cost comparison, not a sharpness test.** `roi_plan` is the single
predicate, planned **once per pane per update** in `refresh_textures` and handed to everything
downstream — the base's `want_step`, `stage_region`, and the commit's step check — so they
cannot disagree about whether a pane is adaptive (a capped base with no region over it is
exactly the "permanently blurry pane" failure). It weighs `region + base` texels against
`decimated_size(size, stage_step)` — what the classic path would render — and engages only at
`MIN_GAIN` (2×) or better. The arithmetic is the pure `roi::gain`, which the activation test
calls directly rather than re-deriving. **Playing is the target case, not an exclusion**: it
only shortens the pan runway (`COVER_PLAYING`). This is what lets it cover the whole target range (the earlier
`roi_step < texture_fit_step` rule was arithmetically dead for any image ≤ 2048 px, i.e. half
of it) while guaranteeing the mode can never cost more than the path it replaces. Zoomed out,
the region approaches the whole image, the ratio collapses and the pane returns to classic.
It also declines a region larger than the backend accepts — with the commit now waiting on
regions, that would stall a pane rather than merely look blurry.

**Geometry** (pure, unit-tested): coordinates in output-texel space at `step`
(`decode::decimated_size`, i.e. `media::Region::whole`'s sizing).
Dims = `COVER` × the rotation-aware visible span (`COVER_PAUSED` 2 for interactive pan
runway; **`COVER_PLAYING` 1** — runway is worthless when every frame needs a new region
anyway; an **operator pane always takes `COVER_PLAYING`**, since its output depends on the
whole input and a region that doubled on pause visibly shifted LUT_ALPHA's tone) plus `2 * QUANTUM`, rounded up to **`QUANTUM` (128)**-texel multiples, clamped to the
image. The `2 * QUANTUM` allowance is not optional: snapping the origin down displaces the
region centre by up to `QUANTUM`, so covering the viewport needs that margin on *each* side —
one `QUANTUM` left the far edge landing at the view centre, blurring half the pane
(`region_covers_the_viewport`). `QUANTUM` also sets the floor region (384², vs 768² at 256).
Origin snaps down to the grid and *slides* inside the image at the edges (dims never shrink).
Pan velocity (`PanVel`) only **biases the origin**, clamped by `bias_limit` so the unbiased
viewport stays covered even if the estimate freezes between paced repaints.

**The centre is `roi::view_center`, not `view.center`.** A pane rotates about the *image*
centre's screen position, so on a rotated pane panned away from that centre the view centre is
**not** what the middle of the cell shows — it is displaced by `2·sin(θ/2)` times the distance
from the image centre, and the displacement *turns with the angle*. Centring the region on
`view.center` therefore left patches of a rotated pane on the blurry base, wandering as the
image was turned (`rotated_pane_centres_on_what_it_shows`). `view_center` is
`canvas::unrotate_screen_to_img` of the cell's midpoint — literally the inverse of the
`paint_rotated_about` that draws the region — so the two cannot drift.

**Staging rides the lock-step commit.** `stage_region` is called from `refresh_textures`
beside `stage`, so a pane is ready only when **both** layers are, and the group flips them
together: `Pane::region_want` → `region_show` mirrors staged → `front`. This is required,
not decorative — with a 256-capped base, a region one frame late would flash a heavily
blurred frame mid-playback, and a comparison tool must not flicker between sharp and blurry.
Pacing playback on the work it takes is what decode and the heavy operators already do. A
non-adaptive pane, or one whose frame isn't decoded (already reported by `stage`), reports
ready with no region.

**Rendering** routes like `stage`: operators (whose instances belong to the pane's worker) and
any output ≥ `ASYNC_RENDER_PIXELS` go off-thread as a `RenderJob` carrying the region; a
small plain region renders inline. The job is filed in `Workers` (`render`, `Flown::Region`)
with the **`RegionKey`** it will land under, so `land_region` files the result straight from
that record instead of reconstructing the key by inverting the job's geometry. For what the
pane shows next there is **one region job per pane** whatever its key (`next_busy`) —
during playback the key changes every frame, so a key-only guard never deduped and jobs
piled up in the worker queue behind the pane's base render; the regions of frames rendered
ahead (§7.4) are queued besides, bounded by the depth.

**Cache**: `RegionCache` on `CimApp` — the `SeqCache` idiom (`BTreeSet<(tick, key)>` LRU +
byte accounting over `CimApp.clock`), 256 MiB of texture bytes. Keys carry the **pane id**, and
every insert first `retire_stale`s that pane's entries for a *different frame or tone*, handing
one back to recycle its texture handle — only one unused for `TEXTURE_REUSE_AFTER` updates
(its tick), for the same driver-stall reason as the base textures (§7); a more recent one is
retired all the same and a texture allocated. That single rule covers both regimes: paused, the
frame and tone hold still so a pane's regions at other origins accumulate and *are* the pan-back
cache; playing, each frame supersedes the last, so the cache stays small.
**Do not "recycle the LRU entry" instead** — that let each pane's insert evict the *previous
pane's* region, so a multi-pane grid held one entry total, every pane missed every frame and,
since regions gate the commit, playback stopped dead (`insert_retires_only_the_pane_s_own_stale_regions`).
`load_cpp_libs` clears the cache (library availability isn't in `tone_sig`); `CIM_DEBUG` reports
resident bytes.

**A live region is never dropped.** Both `retire_stale` and `enforce` take the keys the panes
are showing **or about to show** (`live_regions` = `region_show` + `region_want`) and skip them — the rule `SeqCache::lru_evictable` already follows
for the shown frame. Staging runs ahead of the commit, so between an async region landing for
frame N+1 and the group flipping to it, `region_show` still points at frame N's; retiring that
out from under the painter dropped the pane to its bare `BASE_MAX` base for a frame, which read
as flickering between low and high resolution in the band where regions are large enough to
render off-thread (`a_region_being_shown_is_never_dropped`). For the same reason `paint_region`
does **not** check the setting: `region_show` is written only by the commit, alongside the base
it belongs to, so it stays correct across a toggle and the commit that installs the
full-resolution base is the one that clears it. Protecting `region_want` too costs nothing and
stops a staged region being evicted while the group waits on a slower pane, only to be asked
for again next update. Closing or reloading a pane calls `RegionCache::forget_pane`:
`retire_stale` only ever fires on that pane's *own next insert*, so without it a dead pane's
regions would sit in the budget until the LRU got round to them.

**Nothing may stall the commit.** Regions gating it means any pane that cannot produce one has
to stand aside rather than freeze the timeline: an errored / `tex_error` pane, a pane whose
frame isn't resident, and a plan whose region would exceed the backend limit all report ready
with no region. A synchronous region render reports ready in the same update (it is already in
the cache). A pane's in-flight records are dropped on close and reload
(`Workers::forget_pane`), or a stranded one would block its regions — and so the timeline —
forever; a result whose record is gone (`Workers::land` → `None`) is discarded.

**Operators take reduced input — by design.** The ops `step 1` rule is dropped in adaptive
mode: the base renders from the pow2-decimated image (`roi::base_step` with `ops` — which also
fixes the huge-image ops `tex_error` case, previously undisplayable), and the region path feeds
them the cropped, decimated visible region (one `PaneOps::render_display`, taking a
`media::Region`). `base_step` is the **single** definition of the base's size — `want_step`
renders at it and `gain` weighs it — so the mode can't cost itself something different from
what it charges. The whole decision is the pure `decode::base_texture_step`, which `want_step`
is a thin wrapper over. Note the asymmetry in it: a **plain** pane takes the capped base only
while `roi_plan` engages, and an **operator** pane takes it either while `roi_plan` engages
**or** when full resolution wouldn't fit the backend at all (`texture_fit_step > 1`) — the
latter being the only reason the arm exists, since at `step 1` `stage` refuses that upload
outright and the pane shows `tex_error`. It used to key on the *setting* alone, region or not,
which meant any ordinary-sized operator pane — 3000x4096, nowhere near the 16384 limit — dropped
to a 188x256 base magnified over the whole cell the moment the zoom fell below the engagement
point, playing or paused, while the identical pane on Linear was perfect
(`an_operator_pane_without_a_region_renders_full_resolution`). An operator pane whose plan
declines now renders classically, exactly as with the setting off; only a huge one still sits on
a bare `BASE_MAX` base, where a displayable pane beats an undisplayable one. So
LUT_ALPHA's
auto-contrast becomes **view-dependent**, and the **export — still whole-image ops — differs**
from the adaptive display; both are accepted and the Settings hover says so. `PaneOps` keeps a
per-size instance LRU (`INSTANCES_PER_OP` = 3) so base/region size alternation can't thrash
the heavy C++ `create`/`destroy`.

**Painting**: `region_of(idx)` hands back the committed region's texture and the **image-space**
rect it covers; `paint_region` maps that through the view and rotates it about the **whole
image's** screen pivot (`paint_rotated_about` — its own centre would tear it off the base).
Tone bounds are the **pane's**, never region-local, so a region is byte-identical to the
matching crop of a full render (`region_render_matches_full_subrect`).

**Anything that draws a pane's texture must composite the region too.** The export label
preview drew `pane_texture(idx)` alone, so the moment adaptive engaged it showed the
`BASE_MAX`-capped base — a preview that turned pixelated at an ordinary zoom for an export that
is not pixelated at all (export renders whole-image at full resolution). It now overlays
`region_of` through the same image-space fit (`img_to_preview`), each drawn at its true place
and clipped to the cell — so the region sits on the base exactly as on the canvas.

`render_into` (`media/render.rs`): **U8/U16** build a value-keyed **LUT** (≤ 64 Ki)
then table-look-up per pixel; **F32** maps arithmetically. Mono replicates grey
across R/G/B; alpha = 255. The LUT is a reusable **`ToneLut`** (keyed on
`(lo, hi, mask, entries)` — and a parallel RGB table for Colormap), so a fixed-tone
playback run **reuses one table across frames** instead of rebuilding 64 Ki entries
each frame (the dominant per-frame CPU on a large integer image). Each pane owns its
`ToneLut`: the synchronous stage (`PaneTex.lut`), the render worker (`renderer::Worker`),
and export (`ExportPane`) each reuse one; a small **output** skips the table and maps
arithmetically (bit-identically — see above). `render_into` is a convenience wrapper building
a throwaway `ToneLut` over `Region::whole(size, 1)`.

**Display bounds** (`tone::Stretch`, chosen by `tone::stretch`): `Full` — the nominal
range for integers, the data extent for floats — for the full-range tones (operators,
Raw); `Extent` — the frame's own min/max (`value_extent`) on a >8-bit frame, the nominal
0..=255 on an 8-bit one so it still displays 1:1 — for Linear / Colormap with the clip
off; `Clip(pct)`, a per-tail percentile stretch (default **0.01%**). Bounds are
content-invariant per frame, memoized in `FrameData`'s `OnceLock` cells.

**Tone modes & C++ post-processing.** Each pane picks a `ContrastMode` plus
`ToneOptions` (edited in the Transformations popup, §9):
- **Linear** — min/max map (the frame's extent → [0,255]; an 8-bit frame keeps
  0..=255) with an **optional per-tail percentile clip**: `ToneOptions.clip` is a toggle (`enabled`) + the percentile
  (`clip_bounds(percent)`). The clip **defaults on for >8-bit** sources (robust
  auto-contrast) and **off for 8-bit** (which displays 1:1); both the toggle and the
  percentile are seeded in `add_pane` and editable per pane. The default mode.
- **LUT_ALPHA** — full-range map then the proprietary operator at full strength
  (no options; ignores the clip). Knobs slot in via `draw_tone_options`.
  **GPU builds** (LUT_ALPHA and Details; `imageproc::OPS`' `gpu_library`, so a further
  one is a library name): an optional GPU library (`libcim_lut_alpha_gpu.so`,
  `libcim_details_enhanced_gpu.so` — same symbols and parameters) loads into its
  operator's slot in `imageproc::GPU` beside the CPU one. Which runs is **one machine
  setting**, not a pane's: `Config::gpu_operators` (*Settings > Image operators > GPU
  operators when available*, default on; read from the retired `lut_alpha_gpu` key too),
  mirrored into the process-wide `imageproc::set_gpu_operators` like `force_ops_non_u16`.
  `Ops::for_tone` resolves the **effective** build per operator into `Ops::gpu` (GPU when
  the setting is on and it is loaded, or when it is the only build), so the toggle changes
  nothing for an operator without one; it is part of the instance key (`ensure`) and of
  `tone_sig`, so a flip rebuilds and re-renders — and the export, building its `Ops`
  through the same function, runs the same build. A GPU library whose schema differs from
  the CPU one's is refused (`schemas_differ`), and `gpu_mismatch(op)` names the first
  difference in the Settings hover (`draw_gpu_status`, beside the toggle, also lists the
  GPU builds loaded). Floats compare **by bits**: an unbounded `min`/`max` is `NaN` by the
  ABI, and a derived `==` refused two identical libraries. Each build's one-time device
  start-up (~0.2 s) is paid by `warm_gpu(op)` on a thread of its own the first time `stage`
  sees a pane run that operator on the GPU, which then reads the optional
  `cim_<op>_backend_active` (`gpu_backend(op)`) so Settings can say when the build fell
  back to its CPU code.
- **Boost** — a second proprietary auto-contrast tone with **exactly LUT_ALPHA's
  behaviour** (own library `libcim_boost.so`, `Ops.boost`, same ABI, same exemptions),
  an alternative to it rather than a stage after it. Everything that exempts an operator
  tone — clip (`tone::stretch`), Share clip, region tone / export crop (`tone_region`,
  `tone_sig`) — reads **`ContrastMode::full_range()`** (`is_operator()` plus Raw), and the
  tone picker gates each operator tone on `ContrastMode::library_loaded()`, so a further
  operator tone joins those rules by adding itself to `is_operator` and `library_loaded`.
- **Colormap** — false-colour a **mono** frame through a palette (`crate::palette`:
  viridis / turbo / diverging), using the **same window/clip bounds as Linear**; a
  display-only tone (no operators), rendered via `FrameData::render_cmap` (a per-value
  RGB table in the pane's `ToneLut`) — synchronously when small, on the render pool when
  not, like any other tone. Multi-channel frames fall back to the
  plain render; each texel is still one true source sample (only its colour is the
  palette). The diverging ramp suits a signed **Sub** Compute pane (zero → white).
- **Raw** — the samples **untouched**: an 8-bit frame shown 1:1 (`v` → level `v`). Offered
  in the picker only for 8-bit mono / RGB, non-mask media (`tone::raw_accepts`). It joins the
  operators under **`ContrastMode::full_range()`** — the predicate every exemption reads
  (clip, Share clip, global statistics, manual curve, region tone, export crop) — so its
  bounds are the plain full-range map with no special path; it also drops Details
  (`ops_of` / `ExportPane`). A deeper frame reached through a synced tone gets that same
  full-range map. `--tone raw`.

Plus a per-pane **Share clip** toggle (`ToneOptions.share_clip`) that locks the pane's
display bounds to the **Control** media's own `[lo,hi]` (`control_clip_bounds` — the
Control pane's clip / full-range map on its current frame) instead of computing its own,
for any non-operator tone (not LUT_ALPHA / Boost), so panes are **locked to identical display bounds** and real
intensity differences show as brightness rather than being hidden by per-pane
auto-normalisation. `tone_curve` splits into `own_tone_curve` (a pane's own window —
`own_window`, below, then `tone::frame_bounds`, §2) and the Share-clip path (which reads the
Control's `own_tone_curve`, so it can't recurse; `shares_control_tone` is the predicate); the effective bounds move with the Control pane's frame/clip, so `tone_sig` folds
in the Control frame's identity (`control_frame_key` — pane index + frame `Arc` pointer)
plus its clip/region inputs (cheap — never the computed percentile). Edited in the popup's
**Share clip** row (greys out the clip when on), and round-tripped via `--share-clip`. For
export the bounds are **recomputed per exported frame** (not frozen): a share-clip
`ExportPane` carries a `share_clip` flag, and the plan holds one `ExportPlan::control`
(`ControlBounds` — the Control media's source + its clip/region snapshot, both taken through
`tone::stretch` / `tone_region`); `compose(t)` decodes the Control's frame for `t`, computes
its bounds with the same `tone::frame_bounds` the live path calls, and pushes that one shared
window onto every share-clip pane — so an animated Control is tracked exactly as the live view
tracks it.

Plus a per-pane **Global statistics** toggle (`ToneOptions.global`, popup row between Clip
and Share clip, `--global-stats`): a non-operator tone maps `[min, max]` over **every frame of
its media in memory** (`Media::resident_extent`) instead of the frame's own bounds — one fixed
stretch while a sequence plays. On a **float** media it overrides the clip (the clip row
greys out); on an **integer** one with the clip on it **clips every frame in memory together**
(`wants_global_clip`): each frame's per-value counts, trimmed to the values it holds
(`FrameData::level_counts` → `media::LevelCounts`, memoized), are computed off the UI thread
on `Workers::counts` in batches of `COUNTS_BATCH`, and `drive_global_clips` (each `tick`, after
eviction) keeps the pane's `media::CountsSum` in step with residency — adding frames whose
counts landed, subtracting evicted ones, freeing the sum when the pane stops using it.
`CountsSum::clip_bounds` walks the sum with the frame clip's own walk (`percentile_walk`), so
one frame in memory gives exactly that frame's clip (`the_global_clip_is_the_clip_of_the_frames_pooled`,
`a_global_clip_pools_the_frames_in_memory`). **Until every frame in memory has been counted
once** (`CountsSum::ready`, which then stays set while later frames await theirs) the pane keeps
its own clip (`global_bounds` → `None`): passing through the min/max on the way flashed the
whole screen.
Neither overrides a region (`tone_region` still wins). `CimApp::global_bounds` is the one predicate, read by
`own_window` — so a **Share clip** pane whose Control is on global statistics locks to the
Control's global bounds with no extra path. **Cached, never scanned on the UI thread:** each
frame's sample extent is memoized on the frame (`FrameData::value_extent`, a `OnceLock`) and
computed **on the decode worker** as the frame is decoded (and in `SeqCache::insert` for the
frames that arrive another way), so `resident_extent` is a fold over known values. Bounds
grow / shrink as frames load / evict, so `tone_sig` hashes the bounds themselves (the pane's,
and the Control's for a Share-clip pane), as does the hover preview's key through it. Export
pins the live global window as the pane's fixed `ExportPane::window` (for a Share-clip pane
with a global Control too, instead of the per-frame `ControlBounds`).

Plus a per-pane **Invert** toggle (`ToneOptions::invert`, the last row of the
Visualization group, before the Overlay; `--invert`): every channel `255 − v` **after the
whole tone** — curve, palette, operators, Details — so it swaps black and white on exactly
what was shown. `imageproc::Display::invert`, applied by `render_display` /
`render_display16` (`65535 − v`) through `RgbaSink::invert`, and after the inline renders
(`stage`, `render_region`, thumbnails); part of `tone_sig`; the GPU path doesn't take it.
Overlays are drawn over the inverted image, uninverted.

**Bits** (`ToneOptions::bits_off`, `--bits-off 0x00f0,…`): the first section of the
Transformations panel, collapsed by default, shown only for an integer (8- or 16-bit),
non-mask frame. A **Reset** (every bit back on, greyed while none is off), then one small toggle per bit, top bit to bit 0 (16 to a row when they fit,
else 8, `draw_bits`); a bit no sample sets (`FrameData::bits_used`, an OR scan run on the stats
worker and cached per frame in `Pane::bits_used`) shows off and disabled. A bit turned off reads as 0: the
render's curve carries the kept mask (`Curve::with_keep` — `map_u8` / `map_u16` map
`v & keep`, so the integer tables, the operator input and the small-output arithmetic all
take it), applied by `CimApp::render_curve` at every render site (job, inline, region),
the export (`ExportPane::keep`) and the thumbnails. With any bit off, an automatic tone
maps the **kept bits' range** — `0` to every kept bit up to the frame's highest set one
(`tone::Stretch::Bits`, from the memoized extent), over the clip, global statistics and a
region (`own_window`); a manual curve still applies, and a full-range tone keeps its own
map. Rides the Visualization sync; part of `tone_sig`; on the GPU path an integer frame takes it through the CPU-built table (a float has no bits).

(The old separate **Linear + Clip** mode was folded into Linear's clip toggle.)

**Tone curve (`crate::curve::Curve`).** Every render maps through a `Curve` — points
`(native value, display level 0..=255)` joined linearly and held flat past either end — not
a bare `(lo, hi)`. All the bounds machinery above still yields `[lo, hi]`, wrapped as
`Curve::linear(lo, hi)`, whose map is **bit-identical** to the old `(s - lo) * 255/(hi - lo)`
(empty and inverted windows included; `a_linear_curve_maps_exactly_like_the_old_window`). A
**manual** curve, `ToneOptions::curve` (`None` = automatic), is edited on the
Transformations histogram (§9) and **overrides the clip, global statistics and region tone**,
but not Share clip, which locks to the Control's curve (`tone_curve` → `control_curve` →
`own_tone_curve`; `manual_curve` is the one predicate, ignoring operator tones). The
precedence itself — manual curve → global statistics → the frame's bounds under its clip
and region — is stated once, in `CimApp::own_window` → `ToneWindow { Fixed(Curve) | Frame
{ clip, region } }`, which the live render, the hover preview and the export all read
(the export pins a `Fixed` window and recomputes a `Frame` one per exported frame). `ToneLut`, `imageproc::Display`, `gpu::Tone`, thumbnails
(`thumbs::Window::Fixed`) and `ExportPane::window` all carry the curve; the 16-bit operator
input scales its levels by 257. The GPU's **float** kernel only maps `[lo, hi]`
arithmetically, so `stage` keeps a float frame on a non-linear curve on the CPU (integer
frames index the table, which carries any curve). Round-tripped by `--curve`.

Plus a per-pane **DETAILS_ENHANCED** toggle. The proprietary operators
(`imageproc.rs`) run on a **single-channel 16-bit** render
(`render_into_gray_u16`, mapping the same `[lo,hi]` bounds to `[0,65535]`, one
sample per pixel) so they see full native precision, then the result is expanded
back to grey RGBA and downscaled to 8-bit for the texture. **They run only for
single-channel, non-mask frames with the operator library loaded** — native
`uint16`, plus `uint8` / float while the **"Force operators on non-uint16"** setting
(`Config::force_ops_non_u16`, on by default) is on. Those are scaled to `[0,65535]` by
the same render: an operator tone uses full-range bounds, so `uint8` maps from
`0..=255` and float from its value extent. The app mirrors the setting into the
process-wide `imageproc::set_force_non_u16` (read off the UI thread by the render
workers and the export) and drops every texture and cached region when it changes. Otherwise LUT_ALPHA / Boost / Details fall back to the plain 8-bit LUT render
(`render_into`). **One predicate decides when the operators run —
`imageproc::ops_active(frame, ops)`** (folding in `imageproc::accepts` +
`lut_alpha_available`/`boost_available`/`details_available`, and excluding masks); the UI-gating
`pane_is_op_input` and the pane-indexed `CimApp::pane_ops_active` sit alongside it.
The heavy render **tail** (gray16 render → operators → expand to RGBA, else plain
LUT) is itself a **single function, `imageproc::PaneOps::render_display`**, so the
paths that use it match pixel-for-pixel by construction rather than by discipline.
It takes a **`media::Region`** (`origin`, `out`, `step`) rather than a whole frame, and so
do the three renders under it (`FrameData::render_lut` / `render_cmap` /
`render_gray_u16_lut`). One descriptor covers all three shapes — the whole image
(`Region::whole(size, 1)`), a decimated whole image for a minified pane, and adaptive
mode's viewport region — which is what keeps them **one** function each instead of a
whole-image and a region copy that would have to be kept byte-identical by hand.
`Grid::contiguous()` still recognises the full-image case, so the parallel fast path is
unaffected. The small-output shortcut (map arithmetically instead of building a 64 Ki
table) keys off the **output** size alone: it is bit-identical to the table either way
(the table's entries *are* `map_u8` of their index), which is what lets a region and the
whole-image render it must match sit on opposite sides of the threshold.
**The operator tail is parallel and allocation-free around the C++ call**, matching the
one parallel pass a plain pane makes: `render_gray_u16_lut` splits past `PAR_MIN_PX` like
`fill_lut` (by pixel index when `contiguous()`, by output row for a decimated image or a
region), the grey→RGBA expansion is `media::expand_gray16` (the sink's `par_gray` /
`extend_gray`, never per-pixel pushes), and `PaneOps` keeps the 16-bit buffer and the
Details companion across frames (`PaneOps.gray` / `.companion` — one owner thread, so no
locking; the display RGBA itself can't be reused, it leaves with the texture). The
`CIM_DEBUG` profiler times the expansion as its own row (`TailTimes.expand`, `Metrics.expand`).
It runs in two places: the **export worker** (`export.rs::ExportPane::render` — on
the **cropped region only**, §10) and, for live view, the off-UI-thread
`renderer.rs` `RenderPool` (`renderer::Worker::render`). `stage` splits by weight:
**small renders stay synchronous**
(cheap `render_lut`), while **LUT_ALPHA / details on an accepted
frame — and any render producing ≥ `ASYNC_RENDER_PIXELS`
(~1 MP) of *output texels*** — go off-thread to
`render_display` (the worker's plain-LUT path is pixel-identical by test): a big
synchronous LUT render is itself tens of milliseconds, and on the UI thread it
blocked a whole update — a visible hitch whenever playback stepped while the user
panned. The worker also does the `ColorImage::from_rgba_unmultiplied` conversion (a
full-buffer copy, several ms on a large frame) and hands back a ready `ColorImage`
(`RenderDone.image`), so the UI thread only queues the texture delta (`tex.set`).
The threshold counts **output** texels, not source pixels: a heavily minified pane
stays synchronous because its output really is small, while a lightly decimated
render of a very large frame is still tens of megapixels and belongs off-thread.
`step` is **not** part of the gate — the worker renders at the job's `region`
(`RenderJob::region`, whose `step` `upload_tex` tags the result with), so a decimated
result commits like any other. (Requiring `step == 1` here is what put an adaptive pane's
capped base render back on the UI thread every playback frame, where it also lost
`fill_lut`'s parallel path — see §7.1.) **GPU mode still requires `step == 1`**,
because `tone_into` always maps the whole frame at full resolution and tags the
texture `step: 1`, which a decimated pane's commit could never match.

**The job carries the whole tone (`imageproc::Display`: window, palette, operators, Invert), not
just the window** — built for every live render of a pane by one method, `CimApp::display_of`. It used to carry only `(lo, hi)` and the operator flags, so a Colormap
job would have come back grey — which the live path papered over by keeping *all* Colormap
renders synchronous. The adaptive region path had no such guard, so a Colormap region past
`ASYNC_RENDER_PIXELS` rendered in plain grey: a **band** of zooms, wide enough for the
region to exceed 1 MP but zoomed in enough for `roi_plan` to still engage, whose edges moved
between paused and playing because `COVER` sizes the region
(`worker_renders_the_colormap_palette`). The palette rides in the job now and the `!cmap`
exclusion is gone from both dispatch sites — a big false-coloured frame goes off-thread like
anything else.
The export worker honours the pane's **clip toggle and
percentile** too (`ExportPane.clip: Option<f32>` → `clip_bounds`/`display_bounds`),
so an exported frame matches the live view's tone exactly.

The operators are **loaded at runtime** (`libloading`, Linux-only) at startup
(`imageproc::init(dir)`) from **three separate libraries**, one per operator, by
their file names (plus the optional GPU builds of LUT_ALPHA and Details, above) — `proprietary.yaml`'s (§12.2), else the placeholders in `imageproc::OPS`,
with the display names and C symbol prefixes resolved the same way (`imageproc::Op`). The
directory is the **Library folder** Setting (`config.cpp_lib_dir`): when set,
each lib is loaded as `<dir>/<name>`; when empty, it defaults to a **`LIBS`
folder next to the cim executable** (`<cim location>/LIBS`), and only if the
executable path can't be resolved is the bare name left to the loader search
path (`LD_LIBRARY_PATH`) — see `cpp_lib_dir`. Not linked at build time; a missing
library is silently ignored. Changing the folder in Settings **auto-loads**
without a restart: `update` notices `cpp_lib_dir` changed and calls
`CimApp::load_cpp_libs` → `imageproc::load_missing`, which only ever *adds* a
not-yet-loaded library, never unloads one, so it can't dangle the
`apply`/`destroy` pointers copied into live render/export instances (it then
invalidates textures to re-render when something newly loads, naming what loaded).
Which libraries are present / loaded is reported as an `imageproc::Libs` (one flag per
operator, `names()` for the Settings indicators) rather than positional bools. Repointing an
*already-loaded* operator at a different folder still needs a restart. The operators are **heavy, size-dependent
C++ objects**, so the C ABI is a **create/apply/destroy lifecycle** per operator
(`cim_<op>_create(w,h)` → opaque handle, `cim_<op>_apply(handle, data, len)` on a
**single-channel 16-bit** buffer `len == width*height`, `cim_<op>_destroy`).
**DETAILS_ENHANCED's `apply` takes a second buffer** — the **after-LUT 8-bit**
companion of the same frame: the **current view LUT output** (the 16-bit buffer
after any LUT_ALPHA / Boost, else the linear/clip map, downscaled to 8 bits, built in
`PaneOps::apply`) — so it sees whatever tone the pane is actually showing, not
just the raw 16-bit data.
`imageproc::PaneOps` holds one pane's instances, created lazily and kept in a small
**per-size LRU list** (`INSTANCES_PER_OP` = 3), so heavy construction is paid once per
input size — and adaptive rendering's base/region size alternation (§7.1) reuses both
instead of rebuilding twice a frame; it is owned by the pane's render worker thread
(and by each export pane), so an instance is only ever touched by one thread. Each operator is independent: a missing library
disables only its own feature (`lut_alpha_available` / `boost_available` /
`details_available`). See
`INTEGRATION_CPP.md` for the contract and how to build the `.so`.

**Operator parameters and presets (`op_params.rs`, `canvas/op_params_panel.rs`).** A
library may also export the optional parameter ABI (`cim_<op>_param_*` / `_preset_*` /
`_create_with`, all seven or none — any of the three operators, under its own prefix): its
parameters and its presets, copied once at load into an `op_params::Schema`
(`imageproc::schema(op)`). An operator tone then gets a **Preset** row under LUT in the
Transformations panel, and DETAILS_ENHANCED one under the Details toggle while it is on
(`draw_op_preset_row` — library then user presets, so switching is one
click), and the **⚙** right of it opens a panel docked to its right (one panel, open for
the tone operator or for Details — `OpPanel.open: Option<PanelFor>`; `PanelFor::Tone`
follows a LUT_ALPHA ↔ Boost switch) (`util::dock_beside`, shared with the export
preview): a preset dropdown — the library's, then the user's own with Rename / Delete buttons,
plus Save as / Reset — and every parameter below it. The pane's choice is
`ToneOptions::op_params` (`OpParamSel`, one selection per operator — a pane runs a tone
operator and Details together — so it rides the Visualization sync); `None` per
operator is the library default and builds through plain `create`, exactly as before. Values
are **interned** (`op_params::intern` → `ParamsRef`, a hash of the values) so the tone,
`Ops` and `Display` stay `Copy` and `tone_sig` folds the reference in. **Every parameter is a
construction parameter**: `PaneOps` keys instances on `(size, ParamsRef)` and builds through
`create_with`, and the panel commits an edit only on release (a drag lives in a draft), so a
drag isn't a storm of heavy constructions. `Ops::for_tone` is the one mapping from a tone to
`Ops`, used by `ops_of` and `ExportPane` (which carries `op_params`), so the export builds the
same instances. User presets are saved by parameter **key** in `op_presets.json` beside the
config (§12), so a library that reorders parameters still reads them; `--op-params` round-trips
a pane's values (§11).
**A parameter is a variable number of elements** (`op_params::ParamInfo`): each element
`width` numbers, float or int; the count bounded by `[min_count, max_count]` or **set by an
int scalar** (`count_from` — `window_count` sizing `windows`). `Shape::List` draws one panel
row (a scalar, a list, + / − at its end when it may resize); `Shape::Rows` one row per element
(`[l1 c1; l2 c2]`), under its `col_names`, + / − per row unless driven. A parameter holding
more than `FOLD_OVER` (6) numbers — a matrix — is **folded** to its size and a *Show* until
unfolded (`OpPanel::unfolded`, per operator and key, for the session): too big to edit
faithfully, and it would bury the rest. A value set
(`op_params::Values`) holds each parameter's numbers flat; `flatten` hands the library a
`counts` array beside them (`create_with(w, h, counts, nparams, values, n)`), and
`preset_values` is called twice (size, then fill). **`Schema::normalize` is the one fix-up**
every edit, user preset and replayed `--op-params` goes through — numbers clamped, counts
clamped, a driven count following its driver (new elements: the default preset's, else a
copy of the last) — and `Schema::fits` is what `ensure` checks before anything crosses. A
parameter list `Schema::new` rejects loads the operator without parameters. Keys stay flat in
`op_presets.json` and the view command (`windows=8/8/32/32`). The placeholder
`cpp/lut_alpha.cpp` exercises every shape, and `the_placeholder_library_s_parameters_round_trip`
loads it built (`CIM_TEST_OPS_DIR`, skipped when unset); `cpp/details_enhanced.cpp` exports
two scalars and three presets, loaded by `the_placeholder_details_library_takes_parameters`.

**Off-thread live render (`RenderPool`, §5-ish).** For a heavy pane, `stage`
computes a cheap parameter-only `tone_sig` (contrast/clip%/details/region), and
if no texture of the target `TexKey` is on screen or staged, submits a `RenderJob`
(frame `Arc`, pre-computed `lo/hi` bounds, the pane's `Ops`) and returns not-ready — the
pane keeps showing its last committed frame. Every job is filed in `app::workers::Workers`
under a **tag** the result echoes (`render` / `land`), with what it will land as
(`Flown::Base(TexKey)` or `Flown::Region(RegionKey)`) and whether it renders ahead of
playback: one job per pane for what it shows next (`next_busy`), so rapid tone/frame
changes coalesce, plus the frames rendered ahead (§7.4). Matching by tag rather than by
pane is what lets a pane have several in flight, and drops a result from a pane's
forgotten worker. `pump_render` (each update) stages finished jobs (not `front` — the
lock-step commit flips them); the `TexKey` lets a landed texture be recognised as current
or re-requested. The pool runs **one worker thread per pane**
(keyed by stable pane `id`, spawned lazily on the pane's first heavy render,
dropped by `renderer::RenderPool::forget` on close/reload): different panes render
**in parallel**, while a single pane's operator calls stay **serialised** on its own
thread. That per-pane thread is the sole owner of the pane's (future) proprietary
operator instances — heavy to construct, dimension-keyed, not assumed reentrant — so
they need no locking. A pane's jobs run in the order queued.

**Region-driven tone (`Pane.region_tone`).** When pinned (§9), a pane's linear
bounds come from the shared stats region via `region_display_bounds` — the region's
min/max (clip off) or its per-tail-percentile clip (clip on). Pixels outside the
region that exceed these bounds are clamped (the LUT saturates). LUT_ALPHA / Boost
still run over the whole image. Recomputed on each texture rebuild; replicates to all
panes. **An export crop drives the same thing:** while the Export panel is open and a
crop is set **and switched to Local** (`Export::local`, default Global — the switch right of
its size box, §10), every non-full-range pane's bounds come from `export.region` (taking
precedence over `stats_region`), so the live view previews the region-restricted tone
the export composites; `tone_sig` folds the crop rect in so panes re-render when it
changes/clears.

That precedence — **Local export crop → Local stats region → whole frame**, never for
an operator tone (LUT_ALPHA / Boost) — is `CimApp::tone_region(idx)`, the one place it is stated. It is *policy*;
the maths it feeds is `tone::frame_bounds` (§2). The export snapshots the method's
result into `ExportPane.region`, so a region-pinned pane exports with the bounds it
displays (§10) — it previously had no region on the export side at all.

**Texture filtering:** always **nearest**, at every zoom, both magnification and
minification (`TextureOptions::NEAREST`). The tool is pixel-accurate — an on-screen
pixel must be a true source sample, never a blend — so there is no interpolation option
anywhere (display or export).

### 7.1 GPU display path (`gpu/`, optional — **shelved**, see 7.2)

**What it is.** The path is **opt-in and currently hidden**: `config.hardware_accel` (the
*Hardware acceleration* checkbox in Settings) is off by default, and the checkbox is only
shown — and `wants_gpu` only ever returns true — when the app was launched with
**`CIM_GPU=1`** (`gpu::exposed`). An ordinary run is the CPU
path exactly as it was before this module existed. When it is on *and* the machine has a
hardware adapter (`gpu::wants_gpu`), `main` asks eframe for the **wgpu** renderer
instead of glow, `CimApp` wraps eframe's own device
(`gpu::GpuContext::from_render_state`), and `stage` hands the large full-resolution
renders to `gpu::GpuToneMapper` instead of the render pool. The toned pixels are written
into a `wgpu::Texture` registered with egui (`gpu::GpuTex`, `CachedTex.image ==
TexImage::Native`), so they never enter system memory.

**Why (and why not just "the CPU map, elsewhere").** The CPU tone map is already
row-parallel and near memory bandwidth, so a compute pass that reads its result back
saves nothing — the readback costs what the map saved. The gain is **residency**: a
frame's samples are uploaded once (keyed by the process-unique `FrameData::uid`, since a
pointer would alias after an LRU eviction) and stay in VRAM, so **re-toning** it —
dragging the contrast slider on a 4096² image — is a table upload plus a dispatch instead
of a full-image map plus a full-image texture upload. Playback gains little; that is
expected, and the sample upload is still half the bytes of the RGBA one it replaces.

**Exactness.** The GPU is held to the same bar as the CPU render paths, not a looser one.
Integer sources do **no arithmetic on the GPU**: they index the very table `ToneLut`
built on the CPU (`FrameData::tone_table_rgba`), with the mask rule and the Colormap
palette already folded in, so they are bit-identical by construction. The compute pass
writes a **buffer** which is byte-copied into the texture, rather than writing a storage
texture — that would have inserted an f32→unorm8 quantisation whose rounding the specs
pin only to within 0.6 ULP. Only float sources compute anything, mirroring `map_u8` term
for term; they are tested to ±1 code value (denormal flushing) with NaN/±∞ pinned
exactly. Filtering stays **NEAREST**, as everywhere else.

**Scope.** Only `step == 1` renders of frames ≥ `ASYNC_RENDER_PIXELS` — exactly the
renders the CPU path already judged too big for the UI thread. Panes running the
proprietary C++ operators are excluded outright (closed-source CPU code owned by the
pane's render thread). Decode, the export composite and the Compute reductions are
**deliberately** not on the GPU — see the `gpu` module docs for the reasoning on each,
notably that Mean/Std accumulate in `f64` (which WGSL has no equivalent for) and that
Add/Sub would lose on the readback, their float result being larger than the inputs.

**Backends: `PRIMARY`, never GL** (`gpu::BACKENDS`, handed to *both* the startup probe and
eframe's `WgpuConfiguration`, so the two cannot disagree). A run without acceleration is
already on **glow**, eframe's own OpenGL renderer and the tested path for every VNC /
software-GL machine — wgpu's GLES backend would be a second, worse OpenGL, and it
`unwrap()`s `eglMakeCurrent`, so a display that answers `BadAccess` takes the process down
inside eframe's setup before any fallback here can run. No Vulkan adapter is therefore the
same outcome as no card at all: the CPU path.

**The probe can be wrong, so the start is retried.** The probe has no window, so it can
only answer "this machine has a Vulkan device", not "that device can present to the window
this app is about to open" — a remote / VNC / headless-X session is where those differ. And
eframe does **not** fall back on its own: `run_native` dispatches to `run_wgpu` and returns
its error. So `main::run` is a function taking the renderer, called twice: the wgpu attempt
first and, on `Err`, the whole run again on glow (a line on stderr, and under `CIM_DEBUG` a
log). Hence `cli::Input` / `cli::ViewState` are `Clone` — eframe's app creator is `FnOnce`,
so the second attempt needs its own copy.

**The toned texture is `Rgba8UnormSrgb`** (`GpuTex::FORMAT`), which
`register_native_texture` requires: egui's own managed textures are sRGB and its shader
assumes what it samples is already linear. A plain `Rgba8Unorm` holds the identical bytes
and still draws, but they are then read as linear and gamma-encoded a second time — the
GPU pane looks lighter and flatter than the CPU render of the same pixels, i.e. like a
different tone window, and only above the decimation threshold where the GPU takes over.

**Falling back is the normal case, not the error case.** A machine with no adapter never
builds a context, and a software adapter (llvmpipe) is refused outright — it is slower
than the CPU path it would replace, so taking it would make the toggle a pessimisation.
Any failure — a frame past the device's buffer limits, a lost device —
drops `CimApp.gpu` for the rest of the session, logs under `CIM_DEBUG`, and falls through
to the CPU render *in the same call*. **glow remains the default renderer** and is what
every run with the toggle off — the default — uses, unchanged.

### 7.2 Why the GPU path is shelved (and what was measured)

Kept compiled, tested and documented rather than deleted, behind `CIM_GPU=1`, so the work
can be picked back up. On the deployment it was built for — an **NVIDIA card driven over
VNC** — it measured as a loss on every axis that matters. What was actually found, because
the conclusion is about the *display stack*, not about the tone map:

- **The tone map itself is excellent.** Re-toning a frame already resident in VRAM is
  **under 1 ms**, against ~7 ms for the CPU render. Residency does exactly what §7.1 claims.
- **The frame rate never sees it.** The wgpu renderer costs more per frame than glow does
  there whatever the tone map does, so the win doesn't reach the update.
- **It tears.** A seam between two halves of the window showing different frames — and it
  happens while merely *panning a still frame*, where `stage` early-outs and no render is
  dispatched at all. So it is the Vulkan → X → VNC presentation path, not anything this
  module writes. `PresentMode` is already `AutoVsync` (FIFO) and
  `desired_maximum_frame_latency: Some(1)` changed nothing.
- **It cannot be moved off the UI thread there.** Running the tone map on the pane's render
  worker — the obvious fix for it being synchronous — made a 4.5 ms render take **170 ms**,
  on a *single* pane. The device is monopolised by a presentation slow enough that any
  concurrent use of it queues behind. (Committed and reverted; the reverted commit is worth
  reading before trying it again.)

None of this rules the path out on a **local display**, which is where it should be
evaluated next; that is what the env var is for. Note also that the interaction the path
exists to accelerate — dragging the clip percentile — turned out to be gated by a CPU
percentile scan in front of the render, in *both* modes (§7.3), so the GPU's sub-millisecond
re-tone was never what the user was waiting on.

### 7.3 Percentile histogram memoization (`media/percentile.rs`)

`stage` calls `tone_curve` → `own_tone_curve` **on the UI thread** every update, and
`clip_bounds` memoizes only the default 0.01% — "any other percentile is computed fresh".
Fresh meant re-binning the whole image, so dragging the clip slider scanned ~16.7 M samples
per update on a 4096² frame: ~12 ms of `update`, in CPU and GPU modes alike.

The histogram is a function of the **frame alone**; only the walk over it depends on the
percentile. So the binning is split out (`bin_rect_int` / `bin_rect_float`) and memoized
per frame (`FrameData::hist_int` / `hist_float`, `OnceLock` beside `bounds_full`/`bounds_clip`),
turning every percentile after the first into a walk over 64 Ki bins instead of a scan over
however many million samples. **Whole-image rectangles only** (`covers_frame`) — a right-drag
region bins its own pixels, and is small; the float table is additionally only reused when the
call's `extent` is the frame's own, since the bin edges depend on it.

Bounded on purpose: the integer table is kept only when it is ≤ 1/`HIST_CACHE_RATIO` (1/16) of
the frame's sample bytes, so it is noise for the large frames where the scan is expensive and
skipped for the small ones where the scan is already cheap — worst case a 6.25% overshoot of
`cache_budget_mb`. The float table is a flat 16 KiB (`FLOAT_BINS` = 4096) and always kept.
Results are **identical, not close**: both paths call the same binner, and
`the_memoized_histogram_changes_no_bounds` holds a reused frame against a freshly built one
across a spread of percentiles.


### 7.4 Rendering ahead of playback (`render_ahead`, `app/decode.rs`)

Playback used to keep **one** frame in flight: a step was picked, staged, rendered, and only
committed once it landed — so its frame rate was bounded by the render's *latency* (plus a
UI update per hop, each held to the display's refresh), not by how many frames per second
the workers could actually produce. While playing, `refresh_textures` now ends with
`render_ahead`, which keeps each displayed, advancing pane's worker busy on the frames after
the one being staged, so a due step usually finds its textures already staged and commits
the update it is due:

- **Which frames.** `upcoming(panes, depth)` — the walk `prefetch_playback` also uses, so
  decode and render agree — follows `advance_playback` exactly (loop window, frontier hold,
  fast-forward stride) and, when the display can't keep up with `fps`, the stride the commits
  are actually taking (`Playback.steps_per_commit`, an EMA). Dispatch is round-robin by
  distance (`interleave_prefetch`), so no pane's burst starves the one gating the commit.
  Only decoded frames are rendered; `prefetch_playback` decodes at least one further.
- **Every step, when renders are cheap** (`ahead_stride`). The commits take a varying
  number of steps (2, 3, 3, 2… for 2.6 on average), so frames rendered at the *average*
  stride left the frame a 2-step commit lands on unrendered: that step waited, and a step
  that waited also gives up the time it was owed — 160 fps asked on a ~60 Hz display
  played at ~119, a third of the steps waiting. While rendering every step would take at
  most `RENDER_EVERY_STEP_LOAD` (0.6) of the time — **summed over the shown panes**
  (`2 × Σ render_ema × fps`: each pane has its own worker, but they share the budgeted rayon
  pool and the cores) — every step is rendered, so any count lands on a ready frame; dearer renders keep the commits'
  stride (`commit_stride`). Uploads stay about one per commit even so: the frame a commit
  needs is uploaded first and fills the one-step upload budget (below). The decode prefetch keeps the commits' stride either way —
  decoding the skipped frames would cost reads, not just a render
  (`cheap_renders_cover_every_step_a_commit_may_take`). `step_ready` also counts a frame
  `stage` would render inline (a plain render of a small output) as ready.
- **How deep.** `render_ahead_depth` covers a render's latency at the playback rate (two jobs
  a frame — base and region — measured per pane by `render_ema`, always on like the decode
  EMA; the slowest shown pane sets it),
  plus one — and, rendering every step, the steps one commit takes plus one — within
  `RENDER_AHEAD_MIN`..`RENDER_AHEAD_CAP` (2..8); `AHEAD_BYTES` (256 MiB, shared between the
  panes) stops a pane earlier for big frames.
- **What is queued.** Base jobs (`base_job`, shared with `stage`) and region jobs
  (`render_region` with `ahead`, which always goes off-thread) filed as *ahead* in
  `Workers`, at most `2 × depth` per pane. The textures are staged under their `TexKey` and
  declared wanted (`PaneTex.wanting`) so nothing reuses them; the regions are protected in
  the cache through `Pane.region_ahead` (`live_regions`).
- **Nothing stale is ever shown.** Everything is filed under its whole identity — `TexKey`
  (frame, tone signature, step) and `RegionKey` — so a frame rendered for a tone or zoom since
  changed never matches and is trimmed / retired; during interaction playback drops back to
  rendering on demand until the queue refills. A **Share clip** pane is left out: its tone
  follows the Control's *current* frame, so a frame rendered ahead could never match. The
  GPU display path is left out too (it tones the shown frame itself).
- **Several steps due** (the display slower than `fps`): `advance_playback` lands on the
  furthest due frame already rendered on every displayed pane (`step_ready`) and keeps the
  steps it didn't take owed in `accum`, so the sequence keeps its rate. `steps_per_commit` —
  the stride `upcoming` renders at — averages the steps one **presented frame** spans
  (`present_secs × fps`, at least 1), not the steps taken (they can't exceed what the stride
  already rendered, so it could never grow) nor the steps due at a commit (a hold, below,
  inflates those to the very stride it held for: a stride of 2 once reached — a slow start
  on 3000×4096 frames — then showed every other frame for good). When the steps due dip below
  that stride, the frame due was never rendered: if the one a step further is, playback
  **holds** the current frame one more update (time still owed) and lands on it next, rather
  than wait on a render; with nothing rendered it takes them all and waits, as before. It
  never holds **twice in a row** (`Playback.held`): at `MAX_SKIP_SECS` per step or slower
  (≤ 10 fps) no more than one step is ever due, so a second hold would never end — playback
  froze (`a_stale_commit_stride_neither_skips_nor_freezes`).
- **Known cost.** A pane's worker runs its jobs in order, so after a seek while playing the
  newly wanted frame can queue behind up to `2 × depth` jobs rendered ahead for the old
  position (tens of ms at typical render times) before the queue refills from the new one.

**Uploads are spread out, and done before the frame is due.** egui copies every texture
handed to it during an update in the paint right after, on the main thread (glow can't upload
from another thread). A frame rendered ahead is therefore uploaded while earlier frames are
still on screen — but a burst of them (the queue refilling after a seek or at the start)
would all land in one paint and stall it. So a frame rendered ahead lands in
`Workers::uploads` as a CPU image, and `drain_uploads` (end of `pump_render`) uploads them
nearest first within `upload_budget`, and at least one per update whatever its size. While
playing the budget is **one step's worth** — the texture bytes one commit shows (`step_bytes`,
measured at each commit) — so every update uploads about the same amount: the paint copies
whatever was uploaded, and a looser budget (it was once `max(32 MiB, 2 × step)`) let the
render queue's bursts through, so the paint swung between ~3 and ~20 ms and the frame rate
with it. Paused, or before a step is measured, it is `UPLOAD_FLOOR` (32 MiB), which spreads
only a real burst. One nothing wants any more is dropped instead of uploaded.
A frame needed **now** never waits its turn: `stage` / `stage_region` take it out of the queue
(`take_queued`), `render_ahead` doesn't render a queued one again, and `step_ready` counts it
as ready. Uploaded bytes are counted on every path (`uploaded_now` / `uploaded_last`).
`uploads_of_frames_rendered_ahead_are_rationed` pins the cap, the queue-jumping (two panes
competing for a one-frame budget) and the one-step pacing through a refill burst.

The debug window shows the result: how many playback steps had to wait for a frame after
they were due (`steps_waited` of `steps_committed`), and each shown pane's frames ready
ahead against the current depth — an empty queue means rendering is the limit, a full one
that the display is. `playback_renders_ahead_and_never_shows_a_stale_tone` pins both halves
(whole-image and adaptive), and `staged_textures_commit_reuse_and_trim_by_identity` the
texture bookkeeping.
---

## 8. View / sync model

`ViewTransform` (`view.rs`): `{ zoom, center (image-space), needs_fit }` with `fit`,
`actual_size`, `img_to_screen`/`screen_to_img`, `image_rect`, `zoom_at`, `pan`; zoom
clamps to `[1e-4, 512]`. The toolbar shows the zoom as a **factor** (`fmt_zoom`: `x2`, `x1.5`,
`x0.8`, `x0.33` — two significant digits below 1) in a typeable field (`zoom_edit`; `parse_zoom` takes `x4`, `1/2`, `0.25`, `300%`),
applied about the view centre on Enter / focus loss; the button beside it is `x1` (actual size).
**Media opens at x1**: a view's pending placement (`needs_fit`, applied by `place_views` at
the top of `draw_central`, once every displayed pane's cell is known) lands per
`ViewTransform::place` — `Place::Actual` (zoom 1, centred) unless the **Fit** command
(ResetView) asked for a fit (`request_fit`), which is a one-off. So opening media, a new
Compute pane, and a reload or Scale change that resizes the media all land at x1; only Fit
fits. A view is placed against **every pane it is drawn in at once**
(`place_bounds_within`): the shared view takes the union of all displayed, spatially synced
panes' images — each by its turned outline (`turned_bounds`, the pane's rotation and DAI
angle) — in the part clear in all of their cells (`unobscured(cell, header)`, relative to
each cell's centre, intersected): clear of the toolbar, the pane header (not in A/B), the
**footer** and the frame bar. So a Fit shows each media whole, whatever its size or angle —
a fit sized to that room, x1 centred in it — with the centre offset so the images sit in it
while the view still maps through the whole cell
(`fit_shows_each_media_whole_clear_of_its_bars`).

Each `Pane` has its own `transform`/`frame` plus `sync_spatial`/`sync_temporal`
flags; `CimApp` holds `shared_view`/`shared_frame`. `view_ref/view_mut(i)` and
`frame_disp(i)` return the shared state when synced (a shorter sequence **holds on
its last frame**), else the pane's own. Toggling sync **off** snapshots the shared
state into the pane so it doesn't jump. (Transformations sync is §9.)

**The transport drives one timeline: the focused pane's, when that pane is
temporally unsynced** (`transport()` / `transport_own()` / `transport_frame()` /
`set_transport_frame()` / `transport_len()` / `transport_at_end()` /
`transport_seek()`). An unsynced pane's playhead is its own `Pane.frame`, which
`shared_frame` never moves — so without this the scrubber, the frame counter, the
step keys and playback all wrote `shared_frame` and the pane simply didn't move
while the timeline appeared to run (and playback separately bumped *every*
unsynced pane one step per tick, so they marched in lock-step anyway). Now
`transport()` is the focused pane when it is an unsynced sequence (or one still
discovering), else `loop_control()`; the frame bar reads that pane's length,
end-state, name, resident shading and playhead, and every manual step / scrub /
typed jump / playback commit writes through `set_transport_frame`. Only the driven
timeline moves: with an unsynced pane on the transport the synced panes hold on
`shared_frame` and the *other* unsynced panes stay parked where they were left; on
the shared timeline the unsynced panes hold. `playback_limit` returns the driven
pane's own length/end outright in the pane-own case (nothing else advances, so no
other frontier can hold it back), `prefetch_playback` targets only the panes that
actually advance, `ensure_lookahead` keeps the transport pane's frontier discovered
alongside `loop_control()`'s, and `stage_target`/`frame_at_timeline` apply the
playback prefetch to the driven pane(s) only. `pending_seek`/`drive_seek` stay a
**shared-timeline** mechanism: a pane-own seek clamps to the discovered frontier
instead of riding it. Export is unchanged — it still composes on the shared
timeline (`timeline_len`, `shared_frame`, per-pane `synced_index`).

The **Control** pane (manager's **Control** selector) has two roles: it is the shared
**clip-bounds source** for any *Share clip* pane (§7) — so it may be **any** media — and,
when it's a sequence, it also **drives the loop**. Because a still can now be the Control,
the loop driver is *derived*: `loop_control()` = the Control pane when it's a sequence,
else the first sequence (a still Control supplies the shared bounds but can't drive the
loop). `timeline_len()` / `current_at_end()` and the frontier walks
(`ensure_lookahead`/`prefetch_playback`/`drive_seek`) all read `loop_control()`, while the
scrubber/transport show `transport()` — the same pane unless an unsynced one owns the
transport (below). `ensure_control` now only **clamps** `control` in range (it
no longer repoints onto a sequence). The Control pane is **separate from `current`** (the
focused pane for Single/keyboard/tint), so viewing a still doesn't hijack playback. Picking
a new Control drops the `loop_range` only when `loop_control()` actually changes.

**Scale to the Control (`Pane.scale`, manager's **Scale** toggle, left of Control —
plus one in the manager's "all" row that sets every non-Control pane at once;
`--scale` per pane).** For comparing a same-ratio image of another resolution: the pane's
media is shown **nearest-resampled to the Control's own size** (`FrameData::resample_nearest`
— whole samples copied, never blended, so every shown value is still a true source sample).
It is applied at the **data** level, like a JPEG 2000 reduced level: `Media::set_scale_to`
makes the media *be* that size to everything downstream (`size()` reports the target,
`native_size()` the own size) — view/sync, readout, stats, overlays, Compute inputs. A still
keeps its original in `Still.native` and resamples from it; a sequence stores the target in
`SeqCache.fit`, evicts its resident frames, and resamples in `SeqCache::insert` (so the
fast-scan jumps are covered too). Background decodes carry the target on the job
(`decoder::Job/Done.scale`) and are resampled **on the worker**; `pump_decoder` drops a frame
whose target no longer matches the pane's, rather than resampling a resample.
`CimApp::sync_scales` (each `tick`, after `ensure_control`) recomputes every pane's target
— `None` on the Control itself or when the sizes already match — so changing, reloading or
re-levelling the Control carries the scaled panes along; a changed pane drops its texture,
stats/histogram, overlay textures, adaptive regions and operator instances (and re-fits only
if spatially unsynced — a synced pane already shares the Control's image space). Export
wraps a scaled pane's source in `ExportSource::Scaled` (a scaled still's `Still` snapshot is
already resampled). A Compute recompute carries the target over to its new still so it
isn't treated as a Scale change.

Playback loops over a **window** `loop_bounds(len)` — a user sub-range (`loop_range`,
set by dragging the scrubber brackets; `None` = whole sequence). A full range with an
undiscovered end holds at the frontier rather than wrapping; a sub-range wraps/stops
immediately.

**The frontier playback holds at is the *slowest* one on screen** (`playback_limit`,
used by `advance_playback` **and** `prefetch_playback` so the two agree): the shared
timeline's length/end (`timeline_len` / `current_at_end`), lowered by any *other*
displayed, temporally-synced sequence that is **still discovering**. Otherwise a second
sequence opened next to an already-discovered one was left behind — the timeline ran at
the fast pane's pace while the new pane's frontier only crept forward as it decoded, and
`frame_disp` clamped it to its last discovered frame, so the panes drifted onto
*different* frames while appearing to play together. Only a **still-discovering** pane
holds it back: a genuinely shorter, fully-discovered sequence keeps holding on its last
frame as before, and an errored one (discovery stopped) never stalls playback. Nor does
a still-discovering one whose frontier **already reaches the timeline length**
(`limit_by_frontiers`): it covers every frame the timeline shows, and counting it (clearing
`at_end`) left a short Control unable to wrap — playback held on its last frame waiting
for the longer sequence's end, which the loop never needs. The pane
being waited on catches up by **probe**, not decode (`catching_up`, §4), and a
fast-scannable one usually needs no wait at all — the background offset scan (§4)
completes its length outright. **The manual next/previous-frame controls obey the same window**
(`apply_action(NextFrame/PrevFrame)` → `step_frames(stride, forward)` — and `NextStep` /
`PrevStep`, default Ctrl+F / Ctrl+D, by the Step value whether Step is on or not — shared by the keys,
the wheel scrub, and the frame-bar Prev/Next buttons via `ui.ctx()`), applied to the
**transport's** timeline (above): stepping inside `[lo, hi]` moves one **stride** (the
Step value while it is on, else one frame); a stride that would overshoot an edge stops on
it, and from the edge a sub-range wraps to the other edge, a full range wraps only once
the real end is known. **Steps queue:** each starts from `step_origin` — a pending seek's target when
there is one, else the playhead — so pressing Next `n` times moves `n` frames however
slowly they load; a step past the discovered frontier arms `pending_seek` there (on the
shared timeline — a pane's own playhead still holds at its frontier), which `drive_seek`
rides by header and lands, and the frame readout shows that target meanwhile. Shortcuts
fire **once per press** (`Chord::presses`, egui's `num_presses`), so presses queued behind
a slow frame aren't merged into one. `draw_scrubber` shades resident frames (contiguous runs merged), dims
outside the window, and draws the brackets. `advance_playback` accumulates
**wall-clock time** (`i.time` deltas via `Playback.last_tick` — **never
`stable_dt`**: egui substitutes a fixed `predicted_dt` of 1/60 s for the real
elapsed time on any frame woken by a *delayed* repaint request, i.e. every paced
`request_repaint_after` wake — which silently ran playback at a fraction of the
requested fps unless input events kept the dts real), steps at `fps` carrying the
overshoot into the next interval (capped at one step, so lateness doesn't compound
into a rate error but a stall can't burst), and advances **the transport's**
timeline only (see above). When more than one step is due in an update — the display
presents slower than `fps` asks (vsync at the monitor's refresh, a VNC server's update
rate) — it **jumps** that many frames in one commit (`steps_due`), so 150 fps on a
60 Hz screen plays the sequence at 150 frames/s, showing ~60 of them; only
`MAX_SKIP_SECS` (0.1 s) of backlog counts, so a real stall doesn't leap ahead, and a
render-gated step's backlog is already capped at one step, so a slow operator still
paces playback rather than being skipped over. The **`(N Hz)`** readout counts those skipped
steps too (`Playback.prefetch_steps`, weighted into `ShownRate`), so it reports the
rate the sequence actually plays at rather than the display's commit rate. With a
**fast-forward stride** (`fast_forward` > 1, §6) it steps by `fast_forward` frames
(clamped to the window end), skimming those in between; `prefetch_playback` strides to
match and `ensure_lookahead` probes (headers) rather than decoding the jumped-over
frontier frames, so playback skims a big sequence without reading every frame.
**Reverse** (`Playback::reverse`, the toggle right of Step) plays backward: each step goes
`stride` frames back, stopping on the window's start and wrapping (or stopping) from it.
Where a step lands is one definition, `input::Walk::land`, which `advance_playback` and the
frames prefetched / rendered ahead of it (`upcoming`) both call, so they agree in either
direction. Under a **DAI filter** (§9.1) `Walk::pass` holds the frames that pass: strides
count those only (`land_in`), and Next / Prev (`step_frames`) land through it too.
The frame bar reads, left to right: transport (Play's hover names the wheel scrub), loop
window (its `[` / `]` are buttons putting that end on the playhead — `loop_here`, also
`Action::LoopStartHere` / `LoopEndHere`, default `I` / `P`; the other end is kept unless
the playhead is past it, then it goes to the sequence's end; `[` with no end set leaves it
open — `loop_range`'s `hi == usize::MAX`, `loop_to_end` — so it follows the last frame as
it is discovered, `--loop LO,`), then `fps` slider · **Step** toggle · its value · **Reverse** · Load all / Load
offset (the media's name is in its header, not here). On the right, **`(N Hz)`** — the rate new frames
actually reach the screen (`Playback.shown`, a `ShownRate` fed by each lock-step commit
over the last second; a re-render of the same frame doesn't count), against the `fps`
asked for — then the frame readout.

**Render-gated playback (`playback.prefetch`).** Playback does **not** bump `shared_frame`
directly. When the accumulator is due, `advance_playback` picks the next frame and parks
it in `playback.prefetch` (the candidate next shared frame), then stages the panes toward it;
`refresh_textures` advances `shared_frame` to it only on the commit — i.e. once **every**
on-screen pane has that frame ready. While a prefetch is in flight the accumulator **keeps
counting real time but is capped**: the gate's own latency doesn't stretch the frame interval
(the next frame is due `step` after this one *fired*, not after it committed), yet a slow
proprietary operator still **paces** playback instead of the frame counter racing ahead of
the image. The cap is **one step when the step in flight had to wait** for its frame
(`playback.waited`) — at most one frame fires the moment a long gate lands, never a burst —
and otherwise **one presented frame plus one step**: `present_secs`, the time between updates
whose frame didn't wait (an EMA; waiting updates don't feed it, and the monitor's
refresh interval — `ViewportInfo::monitor_refresh_rate`, when known — seeds it and
floors it), plus the carry. That
distinction matters since a step is in flight nearly always (below): a flat one-step cap
meant one frame per update, so asking for more fps than the screen shows could never skip
and every late update lost time — 120 fps on a 60 Hz screen played at ~45–55 Hz, unsteadily
(`a_rate_above_the_update_rate_skips_frames`). `playback.prefetch` is cleared (playback step abandoned) by
pause, any manual next/prev/seek, and length clamping; when an unsynced pane owns the
transport the commit lands on **its** `frame` instead of `shared_frame`, staged the
same way.

**A commit starts the next step in the same update** (`refresh_textures` →
`stage_and_commit`, then `advance_playback` again and a stage-only pass). `advance_playback`
runs *before* the staging, so on its own the frame after a commit was only picked an update
later: an off-thread render then cost two updates per frame, and since each update waits for
the display's refresh, playback ran at half the refresh rate (~30–40 Hz on a 60 Hz screen
asking for 60) whatever the render cost. The stage-only pass never commits — that update
paints the frame just committed — and when it staged everything synchronously it asks for a
repaint, since no worker will. `off_thread_playback_steps_every_update` pins it.

**Switching media in Single view waits for its texture** (`focus_media` →
`pending_current`). Only displayed panes are staged, so a pane brought back into Single
view still holds the texture of whatever frame it last showed; with an off-thread render
(a C++ operator) that stale frame was drawn until the new one landed — a visible jump back
and forth. `refresh_textures` stages the pending pane beside `current` and makes it
`current` with the lock-step commit (the same update for a synchronous render). One that
can't stage (unfitted, catching up) switches at once.

### 8.1 Timeline hover preview (`app/preview.rs`, `thumbs.rs`)

Hovering the frame bar's scrubber shows a thumbnail of the frame under the cursor plus
its index, floating above the bar. On by default (`Config.timeline_preview`).

**Which frame, and with what tone.** The pane is `preview_pane()` — the **focused** pane
(`current`), since that is the media whose visualization options the preview honours,
falling back to `transport()` when `current` is a **still** (it doesn't track the
scrubber, so its frame wouldn't move as the cursor did — an unsynced sequence now does,
since the transport drives its own playhead). The frame is
`frame_at_timeline` of the hovered index — `frame_disp`'s rule, except that the
transport-owning pane tracks the hovered index directly (its playhead *is* the
timeline). The tone is
the pane's live one (`tone_bounds`'s inputs — clip percentile, Share clip, `tone_region`),
**except** when the frame would run the proprietary operators: those are heavy,
dimension-keyed C++ instances owned by the pane's render thread, and a thumbnail is not
worth a second set, so the preview substitutes plain **Linear at the default clip** and
says so under the image. That is a genuinely different tone, hence the salt in
`preview_key` — filing both under the pane's `tone_sig` would show one as the other.

**Where the work runs.** A dedicated `thumbs::ThumbPool` worker, *not* the `RenderPool`:
that pool is one worker per pane capped at one job each, and its results **gate the
lock-step commit** (§7), so a preview queued there would sit behind the pane's own renders
and could stall the timeline. Being operator-free, a preview has no reason to be pinned to
the pane's thread either. The job carries a `thumbs::Window` rather than a resolved
`(lo, hi)`: a frame the user has never displayed has no memoized bounds, so computing them
is a whole-image percentile scan (§7.3) that must not land on the UI thread mid-sweep —
only the Share-clip case (the Control's *shown* frame, already memoized) resolves up front.
The render is the same `render_lut`/`render_cmap` over `Region::whole(size, step)` with
`step` from `thumbs::step_for` (longest side ≤ `THUMB_PX`, 240), so a preview is a
*decimation of the pane's own render*, pinned by `a_thumbnail_is_the_decimated_pane_render`.
Finished thumbnails go in `ThumbCache`, a plain 128-entry capacity LRU (~29 MiB worst
case), dropped per pane on close/reload like `regions`.

**The cold-frame policy** is the whole design problem: a resident frame costs one decimated
render, but a non-resident one costs a real read (~150 ms/page on a shared mount, §15) and
the cursor crosses hundreds of frames on its way anywhere. Four rules bound it:

1. **Dwell** (`PREVIEW_DWELL`, 200 ms) — a cold frame is fetched only once the cursor has
   *rested* on it. A resident frame previews with no delay at all, so sweeping the loaded
   span (which the scrubber already shades) stays free. `drive_preview` requests its own
   `request_repaint_after` for the remaining dwell, since a resting cursor wakes nothing.
2. **One decode in flight**, superseded rather than cancelled — the decode pool has no
   cancellation — so a stale request simply stops being waited on.
3. **The ordinary decode path** (`request`/`inflight`/`SeqCache`), so a previewed frame is
   resident afterwards (hover-then-click is instant) and evicts under the same LRU. No
   second decode path to keep in step with the first.
4. **Resident-only while playing, and always for video.** Playback owns the decode pool
   (`prefetch_playback`) and a preview competing with it would slow the thing that gates
   the commit; a `VideoReader` is worse, since a non-sequential index kills and respawns
   its ffmpeg child (§3) and would throw away the streaming position playback depends on.

**Split across the frame** so neither half hitches the paint: `draw_scrubber` only *records*
`Preview.hover`, `drive_preview` (from `tick`, on the previous frame's record) decides what
to fetch and render, and `draw_preview` paints whatever the cache holds — in an
`Order::Foreground` `Area` after the frame bar, so it floats over the images instead of
being clipped to the bar. `tick` clears `hover` after reading it, so it is `None` whenever
the pointer is off the track or the bar isn't drawn at all (the `line_hover` idiom). A
preview one frame behind the cursor is invisible next to the dwell.

**Nothing about the box may move while the cursor sweeps** — three separate causes of
flicker, all fixed together:
- **One shape.** The box is laid out from the **plate** (`preview_plate` =
  `thumbs::thumb_size` of the pane's *current* frame — the shape its thumbnails come out
  at), reserved whether or not this thumbnail has landed. A fixed placeholder resized the
  box on every landing; a landed thumbnail of a *different* shape (a mixed-size sequence)
  is now **fitted inside** the plate (`fit_in`) rather than resizing it.
- **Placed by its measured height** (`Preview.box_h`, remembered from the last paint, with
  the plate-derived estimate as a floor) and kept `PREVIEW_GAP` above the track. Laying it
  out from an estimate left the box overlapping the scrubber's top edge whenever it was
  taller than assumed (e.g. the extra `preview.linear` note), which took the pointer's
  hover off the track → preview dropped → box shrank → hover back: a blink loop.
- **A forgiving hover.** The track is 26 px tall and the cursor slides *along* it, so
  `draw_scrubber` also accepts a pointer within `PREVIEW_SLACK` of the rect (and only when
  `layer_id_at` says nothing else is over it) — for the preview record only, never for
  seeking. Exact hit-testing blinked the preview off on the smallest vertical drift, and
  on any frame where `hover_pos` briefly went `None`.

---

## 9. Modes & central drawing (`app/canvas/`)

`Mode = Grid | Single | Ab`. `draw_central` dispatches: **Grid** lays out
`grid_cells` and `draw_pane` per cell (`draw_grid_panes`; ctrl-drag reorders via
`drag_src` + `finish_reorder`, live — below); **Single** fills with `current`; **A/B wipe** (`draw_ab`) splits
`slot_a`/`slot_b` at `ab_split` (draggable divider), pan/zoom acting on the side
under the cursor.

**Live drag-to-reorder** (the pane grid, the panels docked in the view, the Media manager rows,
the DAI lanes; the motion in `util.rs`, the look and the grid's slot picker in `reorder.rs` — use
`reorder::paint_open_slot` / `paint_held_outline` for a new one, so all of them look alike). While an item is held everything is drawn as if it were already dropped:
the others glide (`GLIDE`, 0.12 s, `glide_to` = egui's `animate_value_with_time`
keyed by the pane id or column name, so the glide carries across the reorder) to the
slots the drop would give them (`preview_slot`, tested to equal `remove`+`insert` and
`remap_move`), the held one follows the pointer at the point it was grabbed
(`drag_grab`, `manager_grab`), outlined in `ACCENT` and drawn over the rest, and the
slot it lands in stays open, tinted. The drop is a **move** (`remove` then `insert`,
the others shift) — the grid used to swap two panes. After it the items glide into
place until `drag_settle` / `manager_settle` / `lane_settle`; otherwise they snap, so a
resize never lags. Items are laid out and interact where they really are: only their
**painted shapes** move — `shapes_mark` brackets what one paints on its layer and
`shift_shapes` translates that range of the layer's `PaintList` (`lift` re-adds it last,
over everything). So a pane keeps its real `cell`, which its renders are sized against,
however far its picture glides. A pane's own floating areas (`canvas::PaneArea` — a new per-pane `Area` takes its id from it: a Compute
pane's form or status, the FFT and Surface HUDs) move with it (`shift_pane_areas`,
`transform_layer_shapes` on their layers; the held pane's go on top); their input stays
put too. The grid's cursor dot and lens are off during the drag,
the pictures not being where their cells are. The Media manager marks a row's end
*before* `end_row`, which paints the next row's stripe, so the stripes stay put as the
slots. The grid's slot is the cell nearest the held pane's middle; a list's, the row or
lane its middle is over.

**Pane names:** every place the UI names a pane — header, A/B tags and pickers, frame
bar, media manager, Compute / overlay source pickers, line profile, export labels —
goes through `CimApp::pane_name`: the user's `Pane.custom_name` exactly as typed, or
the media's own name with the *parent folders* prefix (`config.header_parents`). The
rename field is seeded with the shown name, prefix included and all selected, so a
custom name overrides the prefix (deleting the folders removes them for that pane). A Compute pane's
un-renamed name is built live from its sources' `pane_name`s, so renaming a source
renames the result. **Double-clicking a header title** renames in place
(`start_rename` / `draw_rename_field`, state in `CimApp.renaming`): Enter or a click
elsewhere commits, Escape cancels, and a blank name (or the un-renamed one) clears it. The field is
black on white, frameless, inside the header, with its text laid over exactly where the
title's name is drawn.
The name survives reloads and round-trips through the view command (`--name N=TEXT`).
An un-renamed export label still drops the file extension; a user-given name is
used as typed.

**Wheel:** over a pane the wheel **zooms** (about the cursor), but it **scrubs the
sequence** with Ctrl (`wheel_scrub`): **Ctrl** a frame at a time, **Ctrl+Shift** by the
Step value (whether Step is on or not; Shift alone still zooms); up goes back, down forward — routed through
`step_frames`, so it steps the transport's timeline exactly like the next/prev-frame keys
(same frontier-hold / wrap-at-end). Reads the raw wheel events (`util::raw_scroll`, always
populated even under Ctrl); egui's own Ctrl-scroll UI-zoom is never applied (the app pins
`zoom_factor` to `config.ui_scale` each frame). Works in Grid/Single and both A/B sides.

Per pane: the image fills the **whole cell**; the header (top, `HEADER_H`) and footer
(bottom, `footer_area`/`FOOTER_H`) are opaque strips floating **over** the image's
edges, so showing/hiding them never moves the image. All chrome — these pane bars
plus the global toolbar and frame bar — hides together via **`Action::ToggleChrome`**
(default `A`, transient, always back on at startup) for an image-only view, which
also puts a borderless **fullscreen overlay window** over the app's window
(`app/overlay.rs`, an immediate egui viewport drawing `draw_central`): the panes there
lay out in the **screen rect the image area had** (`chrome_fullscreen`, translated by
the drawing viewport's `inner_rect`), so the images sit on the very same pixels, and
each pane whose side lies on that area's edge **paints, pans and hovers out to the
overlay's edge** (`CimApp::bleed`) over the strips the app's window doesn't cover
(title bar, taskbar) — guarded by `headless::the_ui_hidden_overlay_never_moves_the_image`.
**No window that is on screen moves**: taking the app's own window fullscreen did,
and a window that moves shows its last frame at its new place until it draws the next
(DWM gets geometry and frame separately; X11 carries the pixels along) — a one-frame
~23 px jump on ~1 switch in 7, on Windows and over VNC alike, which no reordering of
layout or present fixed. The overlay opens hidden and is revealed only once it has
drawn at its final place; taking it down uncovers the app's window, which drew a fresh
frame just before and never moved. Windows: created as an ordinary window over the
app's client area (so on its monitor; one created fullscreen or undecorated keeps a
DWM frame line), cloaked (`platform::set_cloak`) and turned fullscreen while hidden, then
uncloaked with a frame drawn there (shown uncloaked, a new window can flash white or
black). winit activates a window it makes fullscreen, and the taskbar decides whether
to step aside only on activation — while cloaked it didn't — so `reveal` activates the
app's window and then the overlay again, the overlay topmost meanwhile so nothing comes
to the front. X11: fullscreen on a hidden window applies only once it is mapped, so the
overlay is created undecorated on the monitor's own rect (`monitor_rect`, from the
root's position and `monitor_size` — egui knows no monitor position), where fullscreen
moves nothing; winit's X windows have no background, so once mapped it keeps the
pixels under it (the same image) until it draws. (Measured on Windows with a 12 ms
screen-sampling script: 0 jumps, blanks or flashes in 160 switches; the X11 path is
reasoned from winit's source, not run.) While it is up the app's window stops drawing
its panes (`Overlay::Open`) and the overlay runs `handle_input`, as it has the
keyboard. Every
shortcut still works while hidden (old configs' `toggle_headers` binding is migrated
on load). While a shown bar is under the cursor (`over_chrome`) new pane
interactions (zoom/rotate/reorder/focus) are suppressed so the bar owns the input.
`draw_header` (buttons,
index, name, close ×; when the title is too
wide for the span left of the buttons the **filename is elided** ("…") to the room the
index leaves it — gone entirely below `MIN_NAME_W` — so small grid cells
stay readable, and the title's tooltip then leads with the whole name), `draw_footer`
(`h×w`, native format `uint8`/`uint16`/`float32` via `FrameData::kind_label`, cursor
`x y`, native value; right-aligned, `frame_info`: `frame/known(+)`, `in mem`, sync
markers, cut to the frame number and then dropped when the readout needs the room — it is
there rather than in the header so the filename has the space; its bottom hairline is left out when the frame bar sits right
below, whose own `Frame` border — drawn inside the bar since egui 0.31 — divides them).
While a right-drag shape is drawn (stats zone, new profile line) or the export crop is
being selected, the cursor is `util::precise_cursor`: a custom-bitmap crosshair with an
open centre, so the pixel under the hotspot stays visible. Borders show **only during ctrl-drag** (the held pane and its landing cell); focus is
the header tint. While `selecting_region` (export crop) the left button still pans and
the wheel zooms; the **right** button draws the crop (so reorder/click-focus/stats-region
are suppressed).

**Shared cursor (`cursor_img`/`cursor_pane`).** `draw_central` records the hovered
pane's cursor in **image space** (only when it's over a real pixel, via
`hover_img_pos`) plus which pane it came from, then every pane replicates it: a red
**square on the pixel grid** (`draw_cursor_dot`) and its own native value at that
pixel in the footer (`value_string`). So the same source pixel is read across all panes
at once. The square is whole pixels around the hovered one at every zoom, its corners mapped
image→screen through the pane's own view and rotation so it sits on the pixel's edges; outline or filled per `config.cursor_square_filled` (the
Settings checkbox beside *Cursor square*, shown only while that is on); its side is
`config.cursor_square_size` **image pixels**, centred on the hovered one (the slider
beside it: odd sizes only, `CURSOR_SIZE` 1–15, default **3**, so the square stays on the pixel
grid; 1 is the hovered pixel alone). The dot is **not** drawn on `cursor_pane` (its OS cursor already marks the
spot) and the whole dot is gated on `config.cursor_dot` (a Settings toggle); the
per-pane footer values are always shown. In A/B the single footer (`draw_ab_footer`)
shows the shared position with **both** A and B values, each preceded by its own native
format (`kind_label`, shared with `draw_footer`) — the two media may differ in depth,
which is exactly what A/B is for.

**Magnifying glass (`canvas/lens.rs`, `Action::ToggleLens`, default Ctrl+T).** A
toggle: on, a round lens (`LENS_RADIUS` points, a thin black rim inside a white one, so it shows on any image) replaces the cursor over
the panes and shows what is under it at `CimApp.lens` × **each pane's own zoom** —
`LENS_DEFAULT` (x4) on every use; while it is on the wheel changes the factor
(`lens_wheel`, x1–x64, same speed as zooming; Ctrl+wheel still scrubs) instead of the view.
It is replicated on every image pane (not a Surface or a Compute form) at the shared
cursor, centred where each pane maps that image point — `lens_at`, which unlike
`cursor_img` is also set off the image's pixels — and in A/B each side draws it in its
half. It is drawn last in `draw_central`, so it covers the pane bars like a cursor;
the hovered pane's OS cursor is hidden (`CursorIcon::None`) and the factor is shown
under its lens. It hides (the OS cursor returns) over a pane's header/footer, the A/B
footer, or any non-background layer (windows, toolbar, frame bar). The shared cursor's
square is not drawn in the lens: it would hide the very pixels being magnified.
The lens is a textured triangle fan: a circle in **image space** clipped to each texture's
image rect (`clip_to_rect`), its vertices mapped by the pane's own view + orientation and
then scaled about the cursor — exact on a turned or mirrored pane, since the mapping is
affine. Its pixels come from a **lens patch** (`lens_patch`): a region of the frame and
tone the pane's committed texture shows (`front.shown` / `front.sig`), at full resolution
until the lens itself minifies (then `roi_step` of its own magnification), sized and
snapped like an adaptive region (`region_dims`/`region_origin`, so a moving lens reuses
it), rendered inline through `render_region` and cached in the `RegionCache` under the
pane's id; `Pane.lens_key` protects it like a shown region. Drawing from the displayed
textures instead would magnify their decimation when zoomed out. An **operator pane**
is the exception — its output depends on its whole input, so a patch would tone
differently — and its lens draws from the base and region on screen. The mask overlay
is drawn over either.

Both footers, and every layout's image backdrop and right-drag threshold, are driven by
shared values rather than per-path literals: `CimApp::pane_bg` (the Background setting) and `MIN_DRAG_PX` in `app/mod.rs`.
Both had silently drifted (gray 24 vs 18; a per-axis 4 px test for the export crop
against a diagonal one for the stats region, so a long thin crop was discarded while the
same drag made a valid stats region). The **profile line** keeps its own threshold: it
measures in image space, a different unit.

The header is a **single row** (`header_h_for`): the title on the left, then the
**Auto-reload** toggle, **Reload** (re-reads this media from disk → `pending_reload`),
**Hide** (sets `visible = false` — keeps the pane) and **Close** (removes it) buttons on
the right, matching styles (Close tints red on hover to flag that it removes the pane).
**Reload of a folder re-lists it** (`cli::folder_files`, called on the pane's
`Source::Sequence` before it is reopened): a pane opened from a directory reloads to the
image files in that directory *now*, in the same alphabetical order the open used, so
files a render added — or removed — join or leave its timeline. That is the point of
reloading a folder. A **numbered token** (`PREFIX%0Xu…,START,END`) states its own range,
so it is reopened exactly as given (one **without** its `END` re-expands to the files there
are now); and a folder that no longer holds two or more images
keeps the file list the pane already has, rather than breaking the pane.

**Reload keeps the current frame**, jumping straight to it rather than rediscovering
everything before it. What is captured before the swap is, for a media spanning several
files (a folder, a concatenated run), the **file** the shown frame is in and its **page
within that file** (`Media::local_file`) — not the global index, which the re-listing
above (or a file that grew or shrank) shifts out from under the frame the user was
watching. The fresh media (which starts length 1) is then landed back by the first of
these that works —
0. `Media::locate_file` — the inverse of `local_file`, answered from what the fresh media
   already knows, no I/O: a still run (`FileSeq`) knows its whole file list on open, so
   this is the whole story for a folder of PNGs;
1. `media::fast_jump_to_file` — the file-addressed sibling of `fast_jump`, for a
   `ConcatSeq`: the files **before** the named one are page-counted (binary search where
   the layout allows it, else `Measure::Walk` follows their IFD chains — headers, no
   pixels either way), the global map is extended through the target, and the target
   page is located in its own file by prediction or, failing that, by the same
   anchor/walk `offset_jump` uses. It returns the **global index it landed on**, which
   becomes the frame the seek below restores, plus the anchor to remember. This is what
   makes a **compressed** run land on the file being watched instead of restarting it:
   the page's pixels may well not be raw-readable, and that no longer matters (§4);
2. `media::fast_jump` — for a single multi-page TIFF (nothing to name a file with), or
   when the file-anchored jump can't be made: the layout is regular, so the frame's
   position is *predicted* arithmetically, validated and decoded, growing the known
   length through it in one step;
3. `media::offset_jump` — **the frame's byte offset**, remembered from the last reload
   (`Pane.page_anchor`, a `media::PageAnchor`), re-validated against the fresh file and
   decoded from there **when it can be** — the walk needs no regular layout *and* no
   readable codec, so this is what covers every file `fast_jump` rejects: mixed-shape
   pages, and compressed ones, whose position is pinned here and whose pixels come from
   the ordinary decoder (§4). An anchor is reused only when
   it is for the same **page of the same file** (`PageAnchor::pins` — a concatenation
   anchors a page of one of its files, and a byte offset means something else in another)
   and the file still matches it in full — same length and first-IFD offset, a byte-identical
   page header still at that offset (same shape *and* strip positions), and the page chain
   still entering it through the same predecessor — which is exactly the in-place
   overwrite auto-reload exists for, at a cost of two header reads. Anything structurally
   different fails a check, so the index can never drift onto a wrong frame; the chain is
   then walked once (headers only, capped at `MAX_ANCHOR_WALK`) to rebuild the anchor,
   which still beats riding the frontier a probe per update — and makes the *next* reload
   O(1). `FastScan::open_header` (the header parse split out of `open`) and
   `decode_strips` (shared with `read_page`) are what let this work without a stride;
4. `seek_to` — riding the frontier back with metadata-only probes, as before.

(An unsynced pane sets its own `frame`; a synced loop driver re-`seek_to`s the shared
timeline; other synced panes follow `shared_frame` via `catching_up`.)
(The Transformations controls are a global panel opened from the tool rail, not a per-pane header
button.)

**Auto-reload (file watch).** The **Auto-reload** toggle (fills blue while on, left of
Reload; hidden for a Compute pane, which has its own Auto-refresh) sets `Pane.watch`.
`poll_watches` (run each `update`, before `refresh_textures`) signs the pane's
source file(s) — `watcher::sign_paths` folds each file's **length + mtime + a small
strided byte sample** (`SAMPLE_BYTES` in `SAMPLE_WINDOWS` windows) into a
hash, plus the total length — and reloads the pane once a change has **settled**
(`WATCH_DEBOUNCE`, so a file still being written externally isn't read half-finished;
each further change re-arms the timer). The **byte sample** is the point: the common
case is a tool overwriting a **single multi-page TIFF in place** with identical
dimensions (`tifffile.memmap`), so the length doesn't change and an `mmap` writer
often doesn't bump the mtime until its dirty pages flush — an `(mtime, len)`
signature would miss it entirely, but a `read()` sees the new bytes at once. The
sample is **bounded** (a few KiB per file per poll regardless of file size, never a
bulk read), and applied only for a **small** source (`SAMPLE_MAX_FILES`); a
long numbered run stays on the cheap length+mtime path, since its per-frame files are
written normally and their mtime moves. Only the (heavier) `reload` fires, and only
on quiescence. `Watch.loaded` is the baseline signature (re-based via
`rebaseline_watch` after any reload and when the toggle is switched on, so enabling
never triggers an immediate reload); an unreadable file (mid-rename) simply waits for
the next poll.

**Signing is off the UI thread and rate-limited** — signing is real file I/O (tens of
ms on a network share), and both halves of that used to be wrong: it ran *inline* in
`update`, on *every* repaint (`WATCH_POLL` only paced the idle wake-up, so panning or
zooming signed the source 60–140×/s and hitched the paint). Now `poll_watches`
(a) **requests** a signature at most once per `WATCH_POLL` (`CimApp.watch_polled_at`),
one per pane in flight at a time, and (b) hands the work to
`crate::watcher::FileWatcher` — a `worker::KeyedWorker`, like `offsets::OffsetScanner`:
it is given only the **paths** (never the pane's `Media` / `Source`), signs them and
`request_repaint`s; the UI thread only compares hashes and runs the debounce. Only the
answer to a pane's latest request is delivered, and re-baselining `cancel`s the one in
flight: ids are stable across reload, so a signature in flight when the watch is
re-baselined measured contents that are no longer the baseline. Baselining is likewise asynchronous — `loaded = None`
means "adopt the next signature".

**The signing interval scales with the source's file count** (`CimApp::watch_interval`,
per pane via `Watch.polled_at`; `WATCH_POLL` → `WATCH_POLL_MAX`). A signature costs one
`stat` **per file**, so the cheap-looking metadata path is what scales badly: a 500-file
run at `WATCH_POLL` aimed 2500 filesystem calls a second at the server, which on a
**shared** network mount every other user pays for too. Backing off in proportion keeps
the call *rate* roughly flat instead of scaling with run length, while a lone TIFF — the
case auto-reload exists for — keeps the full 200 ms cadence. Deliberately **not** the
alternative of signing a *subset* of a long run's files: that holds the cadence but
silently stops noticing a change to any file left out. Polling all of them less often
loses neither. While any pane
watches, an otherwise-idle app wakes every `WATCH_POLL` to re-sign — the one
intentional break from "idle requests no repaint", kept moderate to stay VNC-friendly
(a quiet wake changes no pixels, so a delta framebuffer sends ~nothing) (§13/§15).
Hiding the **focused** pane (via the header button or the manager checkbox) moves
focus to the nearest still-shown media (`reselect_if_hidden`), so `current` never
sits on a hidden pane while others are visible. egui window/popup **shadows are
disabled** in `new` so nothing casts under panes or the Compute form.

**Transformations panel** (`draw_transform_panel`). A **single global** floating
window (not a per-pane popup), toggled by the tool rail's **Transformations** button
(between Media and Compute) or `Action::ToggleVis` (default `V`), and stored on
`CimApp.show_transform`. Its contents **track the selected pane** (`current`) — the
title shows that pane's name, and selecting another pane updates it live. It is split
into two collapsible groups, each with its own **Sync** toggle:
- **Visualization** (open by default): the tone `ContrastMode` + its mode-specific
  options (`draw_tone_options` — **the single place to add a tone knob**: grow the
  mode's `ToneOptions` sub-struct, add a row, read it in `stage`/`tone_sig`), the
  Details (**RC**) toggle, and the **Overlay** picker. Its Sync toggle drives
  `set_sync_tone`.
- **Geometry** (open by default): the **Rotate** control. Its Sync toggle drives
  `set_sync_geometry`.
Below the groups, the collapsible **Histogram** section (`canvas/hist_lut.rs`,
`draw_hist_section`; maths in `crate::histo`) — always there. `ensure_pane_histogram` caches the
frame's **`LevelHist`** per pane (`HistCache`, keyed on the decoded frame's `uid`, binned on the
stats worker — below): the samples of a mono
frame, the Rec. 709 luminance of a colour one (whose curve still applies to every channel), **one
bin per value** on an integer frame (u8 / u16 — so pushing it through a curve is exact) and 4096
bins over the **finite** extent of a float one (NaN / ±∞ excluded from bins, extent and mean; none
left → the "No data" state). Top to bottom:
- **Header**: `Lin | Log` (y scale `ln(1 + count)`), **↺** reset to the automatic curve (disabled
  when automatic / read-only), **↗** LUT-editor toggle (drawn pressed while open). The icons are
  painted (`icon_button`) — the default fonts lack ↺ / ↗ / 🗑, and the proportional face lacks
  `→` too (the monospace one has it), so UI text in the proportional font avoids it. The y scale is **view-only and per
  pane** (`Pane.hist_log`, not synced, not persisted): `None` = automatic, i.e. Log when one bin
  holds > 50 % of the samples (a nodata 0…), which is also flagged orange; either button
  overrides it. The editor's Y toggle is the same field.
- **Plot** (`draw_plot`, 150 px): the histogram as a **filled area** at pixel-column resolution
  (`histo::columns` spreads each bin over its width, so no comb when bins and columns don't
  divide — one quad per column in an `epaint::Mesh`, since egui only fills convex polygons) plus
  a 1 px outline; ≤ 16 non-empty bins (labels / classes) or a constant frame draw **bars at the
  true values** instead. Values left of the curve's first point / right of its last are
  **dimmed** (what clips to 0 / 255). The **peak** — the fullest of 256 groups over the extent,
  reported as the fullest bin inside it, so a whole number on an integer frame — is a dashed
  amber line with a small triangle. The pixel under the **shared cursor** (its level in this
  pane's frame — `FrameData::pixel_level`, the sample or the luminance, as binned) is marked
  the same way in green (`HistView::cursor`, `LINE_HOVER_COL`), only while the pointer is
  over the images (`over_view`: a background layer) — not over the panel or any window,
  where the cursor's pane may lie underneath. The **curve** (1.6 px accent; ghosted when read-only, absent
  for operator tones) and its points as hollow handles, the selected / hovered one filled.
  The value axis is the frame's extent widened to the curve's ends — or, under **Global
  statistics** (the pane's own or a shared Control's), the min/max of every frame in memory
  (`global_extent` — never the frame's own, nor the narrower global clip), so the axis holds
  still while a sequence plays — and goes through `Axis::drawable`
  (a degenerate axis becomes a small span centred on its value) and `histo::value_to_x`.
  Editing is unchanged: **drag** a point (clamped between neighbours), **left-click** empty graph
  to add one (and keep dragging it), **right-click** a point to remove it (≥ 2 stay); the **ends
  are pinned** to levels 0 and 255 (`Curve` re-pins after every edit), so an end only moves
  sideways and a point added past an end takes its level. The handles paint on a **sublayer**
  (`set_sublayer`), unclipped, so a point on the graph's edge shows whole above the window
  border. The first edit seeds `ToneOptions::curve` from the automatic curve on screen, so
  nothing jumps; the clip row then reads **Manual** with a Reset, and Global statistics greys.
- **Output ramp** (10 px): the grey each x maps to, one gradient quad per curve segment (exact).
- **x labels** (min / middle / max of the axis), a one-line **note** when the curve is read-only
  or absent (Share clip → the Control's curve; LUT_ALPHA / Boost / Raw; a mask; a constant frame —
  "1 value", editing off), the **readout** `in v → out level` (kept from the last
  hover, blank-but-sized before one), the **Min / Peak / Mean / Max** chips (integers on integer
  frames, else 4 significant digits — `histo::fmt_value`, digits grouped by plain spaces),
  four equal chips spanning the panel's width exactly. Reset is disabled while read-only. Rows
  are spaced 8 px apart; plot, ramp and labels sit flush as one strip. (No Black / White fields:
  the ends are edited on the plot or in the editor's table.)

**LUT editor** (`draw_lut_editor_window`, 684 px). Docked like the export preview: an `Area`
from `dock_beside`, top-aligned to the panel's right edge (its left when there's no room), a
margin-free `Frame::window` with a small header ("LUT editor", a painted ✕), hidden while the
panel is collapsed. It docks by the width it really had last frame (`area_rect`), so on the
left it keeps the gap. Its bottom row gives the points table a fixed 290 px and the output
histogram the rest, so nothing widens the window. When the operator-parameters panel is open too, it docks beside the union of
both. Opened by the ↗ toggle; the open state is **`Config::lut_editor`** (persisted). It edits the
pane's effective tone (`visual_mut`, so it rides the Visualization sync) and is drawn after the
panel's writeback, like the operator panel. Contents:
- **Presets** `Linear | Manual`: Linear writes `Curve::linear` between the current black and
  white; Manual is not a shape (picking it changes nothing). Which one is lit is derived
  (`histo::preset_of`): Linear for a two-point curve, else Manual — so any edit "flips to
  Manual" with no extra state.
- **X** `Data | Clip` (the panel's axis / the curve's window) and **Y** `Lin | Log` (the pane's
  `hist_log`). Segments are selectable buttons whose selection stroke matches their fill (no
  white border); the hovered segment's border is repainted over its neighbours.
- The **big plot** (`draw_plot` with `big`, 8 px headroom so level 255 isn't cut): the same
  drawing plus vertical quarter gridlines,
  level labels 0/64/128/191/255, value labels at quarters, a crosshair at the mapped level and
  a painted tooltip (`in`, `out`).
- **Output · 8-bit**: the 256-level histogram of the displayed result — every `LevelHist` bin
  pushed through `curve.map_u8()` (`histo::output_histogram`, exact on integer frames), cached on
  the `HistCache` keyed on the curve (the cache itself is per frame, which is what `tone_sig`
  would add); levels 0 / 255 in orange at full height.
- **Points** table: `+ Add` (midway in the widest gap, at the curve's level there — `histo::add_point`),
  one row per point: In (`DragValue`, ranged between neighbours), **%** (the share of pixels at or
  below the value — `histo::Cdf`, the clip percentile's scale, so a Linear curve under a 0.1 %
  clip reads ≈ 0.1 % / 99.9 %; editable — the inverse writes In, rounded on integer frames,
  clamped between neighbours; disabled on a constant frame), Out (0–255, disabled for the pinned
  ends), a painted trash-can remove button (disabled at 2 points). The **selected point** (`LutState::selected`, last
  clicked / dragged on either plot or row) is highlighted in the table and filled on both plots.
Both plots and the table edit the same curve live; there is no apply.

A tone edit **does not null the texture**: it only changes the pane's `tone_sig`,
so `stage` re-renders and the lock-step commit swaps in the fresh frame while the
pane keeps showing its last committed `tex`. Nulling `tex` would blank a **heavy**
(async, off-thread) LUT_ALPHA/details render to **black** until it lands — a cheap
LUT refills synchronously the same update so its black is never seen, which is why
only the operator tones flashed. (Only overlay edits drop `overlay_tex`; **reload** and a **newly loaded operator
library** still null `tex` since the frame data, not the signature, changed — while a
Compute **recompute** instead bumps `render_gen` so it keeps the last frame, §9.)

**Two sync groups.** The Transformations split into **two independent** sync groups,
each a checkbox column in the manager's Sync row (and a Sync toggle in the matching
panel group):
- **Visualization (`Pane.sync_tone`, default on).** One `Visual { contrast, tone,
  details, overlay }` per pane plus `shared_visual`; `visual(i)` / `visual_mut(i)` return
  the effective one (shared when synced), read by
  `stage`/`prepare_overlay`/`export_pane`/`view_command`. `set_sync_tone(false)`
  copies the shared set in so nothing jumps.
- **Geometry (`Pane.sync_geometry`, default on).** Follows `shared_rotation` only.
  `rotation_of` returns the effective angle; `set_rotation` writes shared-or-own by it.
  `set_sync_geometry(false)` snapshots the shared angle in.
Editing a synced pane writes the shared set, and every synced pane re-renders on its
own because its effective `tone_sig` changed (no texture nulling — see above). The
first opened media seeds the shared set (`add_pane`); a replayed `--tone`/`--detail`
is per-pane so it unsyncs Visualization, `--rotate` unsyncs Geometry, then `--tsync`
(Visualization) / `--gsync` (Geometry) re-sync (`apply_view_state`).

**Overlays.** A pane may carry an `OverlaySpec { src_id, color, opacity }` — **any
single-channel media** (a boolean mask **or** a grayscale image/sequence) tinted over
it, **or any colour (RGB) media** drawn in its own colours. The source list
(`overlay_source_size`, single-channel or RGB resident frame, excluding the pane
itself) is offered in the panel's **Overlay** row (the chosen name cut with an ellipsis
to the row's room, so it never widens the panel; whole in the list and the hover); for a colour source the row hides
the tint picker (`overlay_src_is_color`) since only the opacity applies to it — the
stored `color` is kept untouched so switching back to a mono source restores it.
The spec is **config only**
so it rides the Visualization sync; the tinted texture is cached separately per pane in
`overlay_tex`. `prepare_overlay` builds it from the source's shown frame (decoded on
demand, so it works even when the source pane isn't drawn) and returns `None` on a mask
pane itself **or on the overlay's own source** (a tone-synced overlay reaches every
synced pane, its source included — a grayscale source would tint over itself; the
export skips it the same way); a **boolean mask** tints where true (`render_mask_rgba`), any **other
single-channel** image tints by normalised intensity (`render_intensity_rgba`, alpha ∝
value through the frame's display range), and a **colour (RGB)** image keeps its own
toned colours at the chosen opacity with pure black transparent (`render_color_rgba`
— the key tests the **stored samples**, not the toned look, so the display range never
turns black opaque or a dark pixel invisible). `draw_pane` **and `draw_ab_side`** paint it at
the base image's rect (1:1), so overlays show in Grid, Single and A/B alike; cleared when
its source closes. **Sizes must match:** a newly selected source whose pixel size differs
from the target is rejected with an `error_popup`, and `prepare_overlay` skips drawing
(never stretches) on any later per-frame size drift.
**Show/hide** is the spec's `shown` flag — the **Show** checkbox right of the alpha, or
`Action::ToggleOverlay` (default `M`) on the selected pane — so a hidden overlay keeps
its source and tint, rides the Visualization sync like the rest of the spec, and is
left out of the export too (the export replicates the view).

**Statistics region (right-drag).** A **right-button drag** selects a rectangle,
stored in **image space** (`stats_region`) so the region and each pane's own stats
**replicate across panes**. `region_overlay_for_pane` (from `draw_pane` and both A/B
sides) runs the selection (`region_input`, secondary-button edge detection), draws the
rubber band, else the outline. It draws **no per-pane chip** (the `μ ± σ` chip that hung under
it was removed at the user's request: the Probe panel shows the numbers). Each pane's zone
statistics come from
`FrameData::zone_stats` — one pass over the zone's **levels** (the sample, or the Rec. 709
luminance on colour, like the Transformations histogram), NaN/±∞ left out — cached per
pane **and probe** (`Pane::probe_stats`, by probe number) keyed on the frame and the pixels
the zone *as shown* covers (`live_shape`: the active zone's live edit during a move / resize,
so the panel follows the drag, rescanning only when it reaches another pixel)
(`probe_zone_stats`, asked by the panel's graph; `Some(None)` = the zone covers no finite
pixel). A cache per probe is what lets switching probes, or releasing a moved zone (which
commits through `move_stats_region`, not `set_stats_region`), keep the last values up. Colour in this UI always means
*which media* (`media_color`, a fixed 10-colour palette by pane index, repeating from the 11th),
never the probes' orange nor the clip orange. **Every statistic a pane shows of its frame** — the zone's,
the zone histograms below, the Transformations histogram and the Bits scan — is computed **off
the UI thread** (`app/stats.rs`: one `KeyedWorker`, `Workers::stats`, keyed by pane and
`stats::Kind` — a zone's by probe number —, newest wins), cached under the frame's `uid`; until a new one lands the last stays
up (decided with the user: a value an update or two late beats a hitch on a large frame). Each
zone scan folds the frame's typed samples once dispatched (`fold_zone_typed`), through the one
colour rule `stats::pixel_level` (the sample, or the Rec. 709 luminance). The **Probe** panel's
**Frame** graph (`canvas/probe_graph.rs`, `probe_frame_graph`; the extent row above the tabs:
`zone_extent_row`) plots **every shown probe of the selected probe's kind**
(`FrameGraph::of`): the one-pixel pins' values on one value axis (`draw_value_axis`), the
zones' (and square pins') histograms, or the lines' profiles (`profiles_graph`, padded to the
longest line, a sample a pixel). The histograms (`Lin | Log`, `zone_log`) are drawn by
`hist_lut::draw_zone_plot` — the panel plot's background, grid and peak markers, one line per
probe and media styled like the line plot's (`LineStyle`: dash, probe group), normalised to
its own peak, every one binned on one shared `histo::ZoneAxis` (the union of their zone
extents; one bin per value on a narrow integer span; `Pane::probe_hist`), hover = the line
closest to the cursor's height (`histo::closest_series`) with a dot and a label · value ·
count tooltip; the last whole set is held (`zone_plot_held`) until every line on the axis has
landed. Every graph of the panel paints the selected probe's lines over the others
(`compare::group_order`) and thickens the hovered one's. **The legend** (`draw_legend`,
`canvas::Legend`) is the `media_table`, one row per media with the selected probe's numbers
(μ / σ / Δμ / Δσ for a zone, value / Δ for a pin, μ / σ / min / max for a line or a series over
time), its swatch the media's colour or, under Colour: Probe, its dash (`legend_dash`). A
click on a row **hides or shows that media's lines** (`Probe::hidden`, pane ids; **All** clears
it); while the pointer is on a row the other media's lines fade (`Probe::legend_hover`, read
the next pass, `graph_tint`). The Δ **reference is `current`**, else the first row. The
statistics and histograms are computed **only while the window is
open**, so a closed one costs nothing. **Escape** closes every floating window — open and
not docked in the view or on a side (`close_floating`, `close_panel`; a side panel goes with
its parent unless that is docked) — and, with none open, removes the **selected probe**
(`remove_probe`, which then selects and activates the last probe left, so Escape pressed again
removes that one; with no probe selected, `clear_shapes`), from `handle_input` — not while a
text field, a popup, a rename or the export crop's selection has the key, nor mid-drag
(`shape_busy`). A plain left **click** (egui's `clicked`: no drag, no long hold) on a probe —
inside a zone, on a line (`probe_at`: a line within reach first, else the smallest zone) —
selects it (`tool_click`, any tool but the Pipette, whose click pins); off them, with the rail's
Zone or Line tool picked, it clears the zone and the line. A plain right-click (a near-zero
right-drag) **on** any probe (`probe_menu_at`: the zone, the line or a kept one) opens its
**menu** (`app/probes.rs`, `open_probe_menu` → `draw_probe_menu`: egui's own menu popup,
`egui::Popup` of `PopupKind::Menu` at the click, items the menu's width, closed by a pick, a click
elsewhere or Escape, which then does nothing else): on the zone **LUT over this zone**, then
the probe's items (the list's own, below); off every probe it does nothing.
A right press shows no rubber band until it has moved `MIN_DRAG_PX`, and the zone stays drawn
under a new one being dragged out (it becomes a kept probe), so a right-click never blinks it. The pane's
`hovered` for the zone and line inputs also counts the pointer over the zone's own move area
(`contains_pointer` on the pane's layer), which covers the pane's response. Once drawn it is
**edited like the export crop** (§10 — the shared `canvas/region_edit.rs`, `EditTarget::Stats`,
live edit in `stats_edit`, committed through `move_stats_region` on release, so the panes'
statistics stay up until the moved zone's land; a drag of it selects its probe): edge/corner handles
resize, a left-drag inside moves — but it has **no box**: its size is what was drawn, and its
**Global / Local** switch is the menu's **LUT over this zone** (decided with the user, design D
of the *Multiple probes* canvas: nothing on the image). Local pins every pane's tone to the
region (`region_tone`, §7) and is shown by the zone's **corners turning into solid brackets**
(`draw_brackets`); it is greyed on a full-range tone (`ContrastMode::full_range`: the operators
and Raw), which a region never restricts. The crop's size box is drawn once per pass
(`RegionEdit::box_drawn`, reset in `draw_central`) on the first pane drawn. A Compute
pane still showing its form (`shows_compute_form`: its image is the 64×64 placeholder)
draws no zone (nor line) and never hosts the box. The crop's box's `DragValue`s cap an **edit**
at the hosting pane's image (`clamp_existing_to_range(false)`): clamping the value shown
reads as an edit, and committed the zone shrunk to a smaller current image — 1×1 px on a
newly added Compute pane. It is
a child of the pane's `ui` (the image area's layer), not an `Area`, so every window
covers it. Scaling the LUT to the zone lives on the menu's switch only — the
statistics UI never duplicates it. Pan/reorder are **primary-button-only** so the right-drag isn't stolen.

**Pane rotation (Alt + drag / Transformations panel Geometry slider).** Each pane
carries a `rotation` (degrees, -180..180) that **rides the Geometry sync**
(`sync_geometry`, independent of the Visualization/tone sync): `rotation_of(i)` returns
the shared angle (`shared_rotation`) when the pane is geometry-synced, else its own, and
`set_rotation(i, °)` writes whichever applies — so editing one synced pane turns them all. **Alt + primary-drag** on a pane spins it to
follow the cursor's angle about the image centre (Photoshop-style, `rotate_drag` holding
the grab pivot + start angle), **snapped to the nearest degree**; the Transformations popup
also has a **Rotate** control: a **1°-step** drag bar plus a **typeable angle** field
(`rotation_edit`; a click selects the whole value so it can be typed over, committed on
Enter / focus loss) and a ⟲ reset. Rotation is applied
**at draw time** (the texture stays unrotated, so no re-render): `paint_rotated` draws the
image (and its overlay) as a textured mesh with the image-rect's four corners rotated about
its centre, clipped to the pane. Because the view is a **similarity** (uniform scale +
translate, no rotation), rotating in image space about the image centre equals rotating the
mapped screen point about the image-centre's screen position — so `rot_img_to_screen` /
`rot_screen_to_img` (used by the cursor dot, value readout, and the profile line — things
that track a specific source *pixel*) stay pixel-aligned with the drawn mesh. Export mirrors it:
`ExportPane.rotation` (radians) un-rotates each sampled point (`unrotate`) so a rendered/encoded
pane matches the rotated live view (`--rotate` round-trips it through the view command).

**Flip.** Each pane also carries a display mirror `flip: [horizontal, vertical]`, riding the
Geometry sync exactly like the rotation (`flip_of` / `set_flip`, `shared_flip`; toggles above
Rotate in the Transformations popup). The orientation a pane is drawn with is
`view::Orient { theta, flip }` (`pane_orient`): mirror about the image centre **first**, then
rotate — so every mapping above (`rot_img_to_screen`, `paint_rotated*`, `roi::view_center`) takes
an `Orient`, and a mirrored mesh corner simply keeps its UV. The DAI angle levels the *raw* image,
so it belongs before the flip (`R(user)·F·R(dai)`); `Orient::compose` folds that into one rotation
by negating the DAI angle when exactly one axis is mirrored. It is the **one** orientation type:
a `media::Zone` holds one (`Zone::corners` maps back through `Orient::inverse`), and the export's
`PaneSampler::unrotate` and the Share-clip Control build theirs with the same `compose` and undo
them with the same `Unorient` — so live, zones and export can't disagree by a rounding.
`--flip -|h|v|hv` round-trips it.

**DAI camera rotation (§9.1).** The angle a pane is *drawn* at is `pane_theta` =
`rotation_of` (the user's, Geometry-synced) **plus** `dai_rotation` — the camera rotation the
media's DAI records for the frame the committed texture shows, while the per-pane
**with DAI** toggle (`Pane.dai_rotate`, on by default, shown under Rotate only when the DAI
has a rotation column) is on. Everything that tracks a source pixel goes through
`pane_theta`, so the user's angle — slider, typed, Alt-drag — is **relative** to the
camera's. `dai_rotate` is deliberately outside the Geometry sync: the DAI is the media's
own, so a synced edit turns each pane relative to *its* camera. Export carries it per
source frame (`ExportPane::dai_rotation`, radians, added in `sampler`), since it varies
along a sequence; `--dai-rotate` (per pane 1/0) round-trips the toggle, emitted only when
one is off.
A **Compute pane** has no DAI of its own and turns with its sources' (`dai_origin`): the
first input (A before B) whose DAI has a rotation, read at the frame that input shows for
the result's frame (a generated sequence's input at that timeline position, a reduction's
source at its shown frame; chains followed). An **FFT** never does — its pixels are
frequencies. A **Surface** turns its footprint instead: the angle is added to the
camera's azimuth (`surface_camera` / `surface_dai_deg`, the HUD keeping the user's), and
its export redraws the plate per distinct angle (`SurfaceDraw` takes the source frame
index).

**Region selection is viewer-aligned, not image-aligned.** The **export crop** and the
**stats region** are both stored in the pane's *unrotated* view frame and converted with the
**plain view** (no rotation), via one shared helper `select_region_bounds` (used by
`screen_rect_to_image` and `finalize_region`): the released rectangle stays axis-aligned with
the **viewer** — exactly what the user dragged — rather than snapping to the (possibly rotated)
image axis. Their overlays draw back with the same plain view. The pane's rotation is re-applied
**downstream, once**: the export's `unrotate` maps each output pixel through the rotation (so a
rotated crop shows the rotated content, with the area outside the image left as transparent
**background**). Because the view is a pure similarity, on an **unrotated** pane this is the
plain rectangle exactly as before — the crop is then clamped to the image bounds (dropping the
background); a **rotated** crop is left un-clamped so it can include the background.

**Every scan over a zone reads the pixels under its outline** (`media::Zone`,
`media/zone.rs`). A zone (the stats zone, the export crop) is a rectangle in the pane's
view frame plus the orientation the pane shows its image with — `CimApp::zone_at(idx,
rect, frame)`: flip, rotation and that frame's DAI angle (`Orient::compose`). Unturned it
is the plain pixel rectangle, every pixel it touches, as before; turned, the pixels whose
centre the pane shows inside it, scanned row by row (`Zone::bounds` / `Zone::span`,
through `media::Pixels`, which every zone scan — `zone_stats`, `zone_hist`,
`region_display_bounds` and the percentile binning — walks). So the chip, the Zone
statistics table and histogram, Measure (each frame with its own DAI angle) and the
Local region tone (`tone_region`, oriented for `stage_target`; folded into `tone_sig`;
re-oriented per exported frame by `ExportPane::orientation`) all measure what is outlined
on screen. Cache keys take `Zone::pixels_key`: the pixel rectangle when plain, the exact
zone when turned. **The zone is drawn as those pixels** (`draw_zone_pixels`, `Zone::outline`):
the outline runs along their edges, turned with the image — a rectangle unturned, a staircase
turned — with the rectangle actually dragged left as a faint guide (its handles sit on it);
zoomed out below `MIN_STEP_ZOOM` (2 screen px per image px) the steps would blur, so a turned
zone draws its rectangle alone. **A pinned pixel's square is whole image pixels** (`Zone::block`,
carrying the pixel): a zone that is a pin (`pin_of`: the Pipette's `pin`, or a kept pixel probe's
`Shape::Pixel(rect, px)`, which `zone_at` asks) holds the `n` × `n` image pixels round *that image
pixel*, square to the *image* — so a pin on a turned pane reads exactly its pixels, its outline is
a turned square on their edges, and it stays on its pixel on every frame whatever that frame's DAI
angle (it used to be re-derived from the screen square per frame, so it hopped between
neighbours while a sequence with a varying DAI rotation played).

**Intensity-profile line (shift + right-drag).** Holding **Shift** while right-dragging
draws an editable **line** (`line_profile`, an image-space `{a, b}` like `stats_region`,
so it **replicates on every pane** and can be edited from any of them). `line_input`
(in `line_overlay_for_pane`, called from `draw_pane` and both A/B sides, right after the
stats overlay) hit-tests the press: near an endpoint → drag it (`LineGrab::Start/End`),
near the body → move the whole line (`Body`), else start a fresh line (`New`);
`region_input` returns early while Shift is held so the stats region doesn't grab the
same button, and `line_input` starts nothing while a zone drag is going (Shift pressed
after it began): one gesture makes a zone or a line, never both. The line and its endpoint handles paint in **amber** (`LINE_COL`). Beside its middle, on the screen-up side, a small label gives its **length in image pixels** (`|b − a|`, the x1 referential whatever the zoom), only while the pointer is on the line (within `LINE_HANDLE`) or it is held. With **Pan**, a left press on the line or within `LINE_HANDLE` of it grabs it like the zone's move area (`line_hit`: an end, or the whole line; the cursor turns to a grab hand), so it moves without Shift. A new line never opens the Probe panel (decided with the user); an open one shows it (`track_probe`). The
Probe panel's **Frame** graph on lines (`canvas/probe_graph.rs::profiles_graph`) — the line's
**Clear line** button sits in its extent row — plots, for every line probe, each **shown** media's
pixel **intensity** (only `visible_indices` — a Hidden pane draws no curve and no
legend entry; colour stays keyed on pane index so a media keeps its colour regardless
of which others are hidden) (`FrameData::intensity_at` — mono
value or Rec. 709 luminance, the rule every per-pixel scalar uses) sampled along the line (`line_samples`, one point per line pixel,
`NaN`/break where a pane's frame doesn't cover it): **position on the x axis, value on the
y axis**, the y range spanning the samples exactly with the true **min / max** labelled at
its ends (two decimals at most; the label column is as wide as its widest label) and
`nice_ticks` between. It shares the Zone statistics window's theme and
parts (`canvas/compare.rs`): `draw_line_plot_styled` (the histogram's background, grid, cursor
line and tooltip; one line per probe and media in its probe style, broken at NaN; the hover
snaps to a sample, picks the line nearest the cursor's height — `histo::closest_series` —
and shows a dot and a `label · value · position` tooltip), then the legend with each media's
μ / σ / min / max along the selected line.
The window resizes both ways: the plot
takes the height, the names the width. The hovered position is stored in
`CimApp.line_hover` (distance along the line, in line pixels) so **every pane** echoes it
as a **green dot** on the line itself (`draw_line_overlay`, `LINE_HOVER_COL`). Leaving the plot clears it (`draw_profile`
resets `line_hover` each frame and only re-sets it while hovered); since the panes draw
*before* the window, a changed hover asks for one more repaint so the dot doesn't lag.

**Zooming the comparison plots** (`app/plot_zoom.rs::PlotZoom`). The Measure, Line profile and
Zone statistics plots take the DAI graph's gestures on their x axis: wheel zooms about the
cursor, drag pans, right-drag / Shift+drag zooms to a part, **Reset graph** (at the right
end of the Probe panel's tabs row, for whichever graph is shown; the DAI graph's own, at its
top right, resets its lanes' y zooms too),
or zooming fully out, resets. The y axis then follows what is in view (the values; each media's peak on the
histogram); the tables still sum up the whole series. The range is kept as the user left it
and only *clamped when drawn*, so a frame whose axis is shorter doesn't lose it. The line's
resets with a new line, the zone's with a new zone or on closing the window. Zoomed, the zone
histogram is binned on `ZoneAxis::fine` (one bin per value of a 16-bit frame) and drawn in
runs of bins (`ZoneAxis::groups`), so a zoom shows single values and, past the first one,
never rescans the zone. The DAI graph's frame axis is a `PlotZoom` too
(`interact_with`): **Follow** is its `Gestures::anchor` (the wheel zooms about the playhead, a
selection sets the width only, `centre_on` keeps a zoomed view on it), a drag that pans
(`Interacted::panned`) turns Follow off, and no pan while a lane or a filter limit is dragged.

**Over time tab** (`app/measure.rs::time_body`, the Probe panel's second tab; the rail's
**Probe** button toggles the panel). It measures the probe of the panel's kind (`time_source`,
a `measure::Source`): the zone (or the whole frame with none), the Pipette's pin, or the line — each frame's samples along
it (`Over::Line`, `profile::samples_on`, folded by `stats_of` into a `ZoneStats`), keyed by its
ends (`ZoneKey::Line`). The metric's buttons are among the graph's options (`Measure::metric_buttons`). The same `draw_line_plot_styled` + legend, but along the **shared
timeline**: x = timeline frame `t` (`XAxis { unit: XUnit::Frame }` labels from 1, a
marker at `shared_frame` in `PLAYHEAD_COL` — the gold every timeline graph marks the current
frame with, the DAI graph's too — a click on the plot `seek_to`s), y = one statistic of each
measured media's frame `frame_at_timeline(i, t)` over the **stats zone**, or the whole frame
while there is none. A `segmented` row under the plot picks **Mean / Std / Min / Max**
(`Metric`); the table sums each line up. Only **resident** frames are measured (like
Compute): each `(pane id, frame)` is `FrameData::zone_stats`-ed once per zone on its own
`KeyedWorker` (the shown frame `request_urgent`), and the result is kept with a `Weak` to the
frame it measured — redone when the resident frame is another allocation, kept after
eviction. Each value is filed with the zone it was measured over, and the zone read is the
live edit: while the zone is dragged every move cancels the pane's queue and asks again
(nearest the playhead first, at most `MAX_QUEUED` queued), and the previous zone's values
stay up until the new ones land, so the plot follows the drag rather than blanking; `forget_pane_work` forgets it; closing the
window cancels the queue. Masks and Surfaces are not measured.

**The Probe panel** (`app/probe.rs`, `PanelKind::Probe`, `probe.show`; replaces the Zone
statistics, Line profile, Measure and Pixel windows, decided with the user). It starts with the
**probe list** (below); the probe it shows (`ProbeKind`: Pixel, Zone, Line) is the selected one
(`ProbeList::selected`, `sync_probes`), and the selection **follows the tool**
(`track_probe`: picking the Pipette opens the panel on its active pin, the Zone and Line tools select
the active zone / line, Pan leaves it). The list sits **beside** the rest when the panel is wide
(`WIDE_AT`, and wider than tall: docked at the bottom), **above** it otherwise (`probe_body`),
with no setting. **Wide** (`probe_body_wide`, two child columns): the list on the left with the
**legend at that column's bottom**, each scrolling past half the height; on the right the kind's
rows, then the tabs with the graph's options and **Reset graph** on the same row, then the
graph. **Tall** (`probe_body_tall`, in a vertical scroll area filling the window, so past the
graph's least height the rest scrolls rather than being cut off): the list, the kind's rows
(the pin's centre / size, the zone's extent, the line's ends and Clear line), the tabs with
Reset graph at the row's end, the options on a row of their own, the graph, then the legend
(scrolling past half the height). The options (`graph_options`) are captioned groups split by
vertical rules: **Colour** (Media | Probe) on both tabs, **Statistic** over time, **Scale**
(Lin | Log) on the histograms. The two tabs (`ProbeTab`): **Frame** (`probe_graph.rs`, above)
and **Over time** (below), both every probe on one graph with the same legend. The legend keeps
one row per media, so many sequences add rows, never columns. Closing the panel with the Pipette picked puts Pan back. `Action::ToggleProbe` (default **J**) shows / hides it like the rail's button; `Action::ToolPan` (default **H**) picks Pan. (A line's
kymograph was removed at the user's request.) The zone's Frame histograms hold the last whole set
(`zone_plot_held`, with its axis) until every media's histogram for the next frame has landed, so
playing never blanks the plot; the media tables' values are selectable labels. With the Pipette, the lens also draws the probe's orange square round its centre pixel
(`paint_lens`, mapped through the pane's view frame like the pane's own `draw_probe`).

**Kept probes** (`app/probes.rs`, design H of the *Multiple probes* canvas, decided with the
user). **Every drawing is a new probe**: a zone drawn, a line drawn, a pixel pinned (a click with
the Pipette, **K**, Ctrl + right-click) joins `CimApp::probes` (`ProbeList`), numbered with the
smallest number free (from 1 again once cleared), never renumbered while it lives. The stats zone and the profile line stay what every existing path reads: they
are the list's **active** zone and line (`ProbeList::zone` / `line`), and `ProbeList::sync` (each
`tick`, `sync_probes`) keeps the list in step with whatever changed them — a zone (line) where
there was none, or one announced new by `expect_zone` / `expect_line` (from `finalize_region`, the
line's `LineGrab::New`, `pin_pixel(.., new: true)`), is added; one changed moves the active probe
(handles, a typed pin centre); one cleared (Escape, a click off it with the tool) removes it. So
the Local tone, the Frame tab, the export and the Surface drape are unchanged: they read the
active one. The others are drawn by `draw_kept_probes` (after the zone and line overlays, Grid /
Single and both A/B sides) as outlines with a **tag** — the number (and name), amber, filled
while selected or hovered — at a zone's top-left or a line's start; a click on a tag makes that
probe active (`activate_probe`: back into the stats zone or line), a right-click opens the menu.
**An outline takes its graph line's style** (`probe_style`, also the active zone's and line's):
under **Colour: Media** the pane's media colour and the probe's dash, under **Colour: Probe** the
probe's colour (`probe_color`, an 8-colour palette of its own, only in that mode) and the media's
dash (`Dash::nth` of the pane's place among the shown ones; eight dashes before they repeat). A
pin too small to see on screen gets a crosshair in that colour (`draw_zone_marker`). The list
(`probe_list`): one row per probe — tag, line sample, name, place, then a painted **eye**
(`Icon::Eye` / `EyeOff`: hide / show) and **cross** (remove) — a click activates, a double-click
renames, a **right-click** offers **Rename… / Hide / Remove** only (`probe_menu_items`, Remove in red
`DANGER`; the same items, in the same egui menu, as a tag's or a shape's; the zone's menu adds
**LUT over this zone**); **Delete** or **Backspace** removes the selected probe (`handle_input`,
not while a field or a menu has the key), and so does Escape; a removal selects and activates
the last probe left (`remove_probe`). Renaming edits the row in place, the old name selected
whole; the field asks for the keyboard (and its window's, `ViewportCommand::Focus`, as Rename
may be picked on the images while the panel is an OS window) until it has it
(`ProbeList::rename_held`), and only losing it after that ends the rename. The list is laid out
like the legend (rows on the panel, no frame); a row's fill is painted under its buttons. The
legend names each media with its index (`legend_name`). A tag (and the hit test) follows a zone or line being dragged (`live_shape`). **Hide** keeps the probe but makes it neither the zone nor the line, nor drawn, nor
measured. **Clear all** under it. No Keep / Ctrl + click (decided with the user). Hover is shared:
a row, a tag or a graph line sets `hover_now`, read next pass as `hovered`.

**Over time** (`measure.rs::probe_time_graph`): every shown probe of every measured media
on **one graph, in raw values** (no Δ mode, decided with the user), through
`canvas::draw_line_plot_styled` — a `LineStyle` per line (its `Dash`, the group it belongs to —
the probe, selected / singled out / faded together — and a tooltip label); the **Statistic**
(Mean / Std / Min / Max) among the options; every media is measured (hidden ones too, for the
legend), the legend summing the selected probe's series up per media. The measurements are keyed
per probe: `Measure::series` and the worker's keys carry a **slot** (the probe's number; 0 = the
whole frame, which the graph shows when no probe is kept). A click on a line activates its
probe and seeks there.

**Pipette** (`app/pipette.rs`, the rail's fourth tool, `Tool::Pipette`).
It reads a **probe**: a square of `pipette.size` image pixels round a centre pixel (an even
side's extra pixel goes after the centre, right and below: `before(n) = (n − 1) / 2`). It adds
**no statistic of its own** — a pixel's profile over time is Measure on a 1 × 1 zone. It only
**pins** (its live Cursor mode was removed at the user's request; under the pointer a square shows
what a click would pin, `draw_probe`): the pin **is the stats zone**, and `pipette.pin` keeps the
zone and its image pixel: a left-click with the tool (`tool_click` → `pin_at_screen`; a left-drag still pans, as with
Pan: `tool_drag_start` leaves it alone), a typed centre, or `Action::PinPixel` (default **K** — P is the loop's end — or **Ctrl + right-click**, caught in `region_input` before a zone can start; with any tool, at
`cursor_img`) sets `stats_region` to `probe_rect`. So the Probe panel and the
Local tone all read it unchanged. `probe_rect` centres the zone, in the pane's unrotated view
frame like every zone, on where the pane shows the pixel's centre (`Orient::apply` about the image
centre; unturned, rounded to whole pixels so a plain zone touches no neighbour), so on a turned or
mirrored pane the zone holds that pixel. Moving or resizing a pin goes through `move_stats_region`, which unlike
`set_stats_region` keeps the panes' statistics up until the new ones land, as a zone drag does.
**Size:** a slider to `SLIDER_MAX` (64) beside a field that takes any size up to the image;
**Alt + wheel** over an image with the tool steps it a pixel per wheel line (`probe_wheel`,
accumulating fine wheels), resizing a pin round its centre. With the tool, the zone's handles are
off (`region_handles`): the Pipette moves it by pinning. Its rows in the panel (`pipette_controls`) are the centre
(DragValues) and the size; on the Frame graph a 1-pixel pin is on the value axis with every
other one-pixel pin, its legend value and Δ to the selected media (`MediaColumns<2>`: the table
is generic over its column count); a larger square is a zone there. **Ctrl+C** with the tool (not while a text field
has the key) copies the probe as tab-separated rows (`copy_probe`: media, x, y, then the value, or
size, mean, std, min, max), integers whole and floats in full. Drawing: a zone
smaller than `MARKER_BELOW` on screen gets a crosshair round it in its outline's colour
(`draw_zone_marker`), so a pin stays findable zoomed out. **Over time** on a 1 × 1 probe (`one_pixel`) is headed
`Pixel (x, y)`, plots the value (Mean, whatever metric is picked) and hides the metric buttons.

**Compute panes.** A *generated* pane whose image is derived from other panes. The
**tool rail**'s "Compute" button sets `pending_compute_create`; the deferred
`add_compute_pane` adds an **unconfigured** Compute pane. `draw_compute_ui` (a
foreground `Area` over the pane) has two states keyed on `Compute.computed`:
while `false` it shows the **config form** (mode + source combos — a binary op draws its
`+` / `−` centred between A and B — and a **Compute** button), **centred** on the pane,
which draws nothing else (`pane_texture` is `None` until computed, so the placeholder
frame never shows); that button sets `pending_recompute` (run at the top of the next `update`,
before `refresh_textures`, so the result never flashes black — §13) → `recompute_pane`,
which sets `computed = true` once a result exists, so the **result image** then shows with only
its status line (top-left, under the header) (no panel at all when that is empty) — there is **no Refresh or Save
button**, since a computed pane refreshes itself (and exporting covers writing it out). `Pane.compute` holds the `kind`, source id(s), `computed` (a result
exists → show it instead of the form) and `armed` (the user pressed **Compute**, or a
view command replayed the pane → it refreshes itself from now on). The two are separate
so a compute that *failed* still retries: a replayed pane whose source frames aren't
resident yet, or one waiting on an upstream Compute pane in a chain, recomputes as soon
as they land.

**Every Compute result is computed off the UI thread** (§17), on one worker:
`Workers::compute`, a `KeyedWorker` keyed by `(pane id, JobKey)` — `Reduce`, `Frame(k)`
(one frame of a generated sequence) or `Surface` — so a pane has several jobs at once.
The UI thread gathers the inputs (`Arc`ed frames, cheap), queues a `ComputeJob`, and
`drain_compute` (top of `refresh_auto_compute`) installs what landed; `run_compute`
runs each job inside the CPU pool (`cpu::install`). The shown frame's job (and a
Surface's) is queued **urgent** / `promote`d to the front, so a fill never delays what
is on screen. Closing a pane cancels its jobs (`Workers::forget_closed`); rebuilding a
generated sequence cancels its queued frames. While a pane has a job on its way the
form's Compute button is disabled (`computing`) and a first reduction shows
*Computing…*. The last result always stays up until the next lands. (Decided with the
user: all modes async, Add/Sub included; a reduction finishes before the newest is
asked for.) `media::Reduce` modes:
- **Mean | Median | Std** — `recompute_pane` → `reduce_job` gathers **one** source's
  **resident** frames into a `JobKey::Reduce` job running `media::reduce_frames`
  (per-pixel/-channel, `f64` accumulation → `f32`; Median is a per-sample `select_nth`
  over the stack, NaNs skipped, an even stack averaging its two middle values). **One
  at a time per pane**: while one runs the pane isn't recomputed; when it lands
  (`install_result`), a signature that moved meanwhile asks for the next — so a source
  that keeps decoding during playback still shows progress.
- **Add | Sub** (`Reduce::is_binary`) — the result is a **generated sequence**
  (`Media::Computed`, §3), not a still: `compute_binary` builds it *empty*, spanning the
  inputs' timeline (`binary_span`: the longer input, an unsynced input counting as one
  frame — the export's `export_timeline` rule). Result frame `k` is
  `media::generate_frame` → `combine_frames` (`A + B` / signed `A − B`, float) of the frame each input shows
  at timeline position `k` (`binary_input_frame` = `synced_index`, i.e. `frame_disp`'s
  rule). `drive_binary_compute` (run by `refresh_auto_compute`, before
  `refresh_textures`) then fills it in two passes:
  1. **Shown first.** The pane's `frame_disp` and `stage_target` (the frame playback is
     about to commit) are queued **urgent** by `ensure_binary_frame` →
     `request_binary_frame` when their inputs are in memory, otherwise a decode is
     `request`ed for a missing file-backed input (so a *hidden* source still loads) and
     an upstream generated input is ensured recursively. Landing anywhere on the
     timeline therefore never works through the frames before the shown one.
  2. **The fill.** Every other frame whose inputs are **already in memory**, forward from
     the shown frame then backward, at most `FILL_QUEUE` (4) queued per pane; each
     landing wakes the UI for the next. `Compute.filling` stays set while frames are
     queued or left over. Frames already `done` are skipped — see §3 — and nothing is
     decoded for the fill. A size mismatch is checked on the UI thread before queuing
     (`combines`) and reported at once.
  Landed frames are `touch`ed at the current clock, so at the budget ceiling they
  evict older frames of *other* media (the intended trade: one memory pool). In
  `stage`, a missing generated frame holds the lock-step commit only while
  `binary_frame_expected` says it is still coming — its job queued, or its inputs
  (decodable and not errored, or upstream-expected); an errored input or a size
  mismatch never stalls the others.
  Sources may be stills; reductions need ≥2 frames (`compute_sources`) — which an
  Add/Sub result spanning a sequence has, so **Mean/Median/Std can read an Add/Sub pane** like
  any sequence (its resident frames).
- **FFT** (`Reduce::Fft`) — a generated sequence like Add/Sub's, over **one** source:
  result frame `k` is the **2D Fourier spectrum** of the frame the source shows at `k`.
  `Reduce::is_generated` (Add, Sub, FFT) is what the sequence machinery keys on —
  `compute_binary` builds it, `binary_inputs` returns `(kind, a, Option<b>)` (`None` for
  FFT) and every pass above walks `once(a).chain(b)`; `is_binary` still means *two
  sources* (the form's B picker, the `A,B` token, the `A ± B` name). The frame maths is
  `media::generate_frame` → `crate::fft::fft_frame`: the frame's intensity (its
  Rec. 709 luminance, the line profile's rule; a non-finite pixel counts as the mean of the finite
  ones), its unnormalised DFT in `f64` (radix-2 for power-of-two lengths, Bluestein's
  chirp-z over a power-of-two convolution for any other — no FFT crate), **centred**
  (`fftshift`: zero frequency at pixel `(w/2, h/2)`), `f32` at the source's size, shown
  as the pane's **view** (`crate::fft::FftView`, `Compute::fft`, picked with three
  text buttons — Magnitude / Phase / Domain — in a bottom-left HUD once computed, the
  Surface HUD's place and frame (`surface_ui::hud_frame`, `draw_fft_hud`); the form
  offers no options): **Magnitude** `log10(1 + |F|)` and **Phase** `arg F` in
  radians are one channel; **Domain** colouring is RGB, `log10(1 + |F|)` times the
  phase's full-saturation hue (red at 0, green at 2π/3, blue at −2π/3), so the tone
  window sets its brightness. The view is folded into `compute_sig`, so switching it
  rebuilds the sequence; it is carried by `ComputeJob::Frame` and
  `ExportSource::Computed` into `generate_frame`, and named in the result
  (`FFT Phase · a.tif`). No window is applied, so a frame
  whose edges don't match shows the usual axis cross. Its frames are Compute-worker
  jobs like Add/Sub's (measured ~80 / ~135 ms each for 2048² / 2560×1706 in a dev
  build — the release one is faster). Sources: any pane that isn't a mask. View command
  `compute:fft:<src>[:phase|:domain]` (Magnitude, the default, left out). Export replays it per frame (`ExportSource::Computed` with no `b`).
  A `B` left over from the form is dropped when a one-source mode computes
  (`recompute_pane`).
- **Divide** (`Reduce::Divide`, after Sub in the picker) — a generated sequence over **one**
  source like FFT's: frame `k` is the source's frame at `k` divided by the pane's
  `media::Divisor` (`Compute::div`, chosen in the form under the source): a **Constant**
  (any non-zero number → `f32`, `x / c`) or a **Power of 2** `2^n` (`n` 0–16), also
  `f32` whatever the frame's type (exact: a power of two drops no fraction).
  `media::divide_frame`; the divisor is part of
  `compute_sig` and the name (`Divide 2^3 · a.tif`), and rides with the FFT view in
  `media::GenOpts` through `ComputeJob::Frame`, `generate_frame` and
  `ExportSource::Computed`. View command `compute:div:<src>:<c2.5|p3>`.
- **Surface** (`Reduce::is_surface`) — not an image at all: an interactive **3D height
  field of one source pane's current frame** (x/y = pixel, height = value), ImageJ's
  *Surface Plot* adapted to cim. Described below.

**Surface** (`crate::surface` maths, `app/surface.rs` state + refresh,
`canvas/surface_ui.rs` drawing). The design spec and mockups this follows were handed
over as `docs/design/surface-3d/` (not in the tree).
- **Form.** *Surface* is one more entry of the Mode picker, with nothing but its source:
  a surface always **follows playback** (the frame its source shows), covers the
  **whole frame** and takes its heights from the **raw values**; it starts on the
  *Auto* grid and *Mean* cells, both changed from the HUD. (Earlier there were form
  rows for a pinned frame, display-level heights, the grid, the cell value and a
  stats-zone region; all were dropped.) Sources: any pane that isn't a mask (`compute_sources`). A Surface pane
  is **never a source** of anything (its media is only the placeholder) — excluded from
  every operation's list.
- **State.** Every `Compute` carries a boxed `SurfaceView` (so the form keeps its
  Surface choices across mode switches): `opts: SurfaceOpts` (HUD + `Camera`) and three
  caches, each rebuilt only when its own key moves:
  1. **grid** — `surface::build_grid`: one value per block of the whole frame at the
     grid factor, NaN/±∞ left out
     of a block (a block of nothing else is a hole), RGB as luminance (+ per-channel
     means for colour). The **cell value** (`CellValue`, HUD) picks it: **Mean**,
     or **Max** / **Min** — the block's extreme pixel (its colour too), so a
     single-pixel anomaly keeps its full height at any grid factor instead of being
     diluted factor²-fold; the grid then records each point's extreme pixel (`at`) and
     the probe snaps to it (`Grid::probe`). `Grid::mean` is the footprint's luminance
     mean (for centring). Key: frame `uid`, factor, cell value. `GridSel::Auto` = `auto_factor`:
     the smallest power of two keeping ≤ `CELL_CAP` (80 k) points.
  2. **cells** — `surface::tone_cells`: per-point height `0..=1` and base colour. The
     colour is the **source pane's own tone** — `tone_curve(src, frame)` (Share clip,
     manual curve, global statistics, region tone all included) through `Curve::map_u8`,
     the very map the 2D `ToneLut` tabulates, and the palette under Colormap — so a
     point is the gray the 2D pane shows. Heights are the raw values, normalised to the frame's
     `value_extent` (the media's `resident_extent` under Global statistics); a flat
     extent is a flat plane at 0. **Centre on mean** (HUD) instead measures heights from
     the footprint mean, `−1..=1` over the larger of its distances to the extent's ends,
     so values below the mean go below the base plane. Key: grid key, curve, palette,
     extent, centred.
     A source that runs the **operators** (LUT_ALPHA / Boost / Details — `ops_active`)
     has no curve describing its look, so its colours are read from the operators'
     **8-bit output**: the build renders the whole source frame through
     `PaneOps::render_display` (the pane's own instances, `SurfaceView::ops`, kept
     across frames) and `surface::colors_from_display` takes each point's block mean,
     or its extreme pixel's colour under Max / Min. An operator tone whose operators
     can't run falls back to the **default Linear clip** — its own full-range window
     left a dim 16-bit frame black. One decision (`app::surface::cell_tone` →
     `CellTone`) and one render (`surface_cells`) serve the live build and the
     export's per-frame draw, which owns its own instances. Heights stay raw values.
  3. **mesh** (`MeshCache`, built at draw time when the rect is known) — the projected
     points, the `Projector` and one `epaint::Mesh` behind an `Arc` (re-added each frame
     for free). Key: cells key, camera, centred, plot rect, drag stride.
  `drive_surfaces` (end of `refresh_auto_compute`, before `refresh_textures`) refreshes
  levels 1–2 for every armed, computed Surface pane from `surface_frame` — the source's
  `frame_disp` (the rule Add/Sub read with). The build itself is **off the UI thread**:
  a `JobKey::Surface` job on the Compute worker (queued urgent; inside the CPU pool, the
  installed grid reused when only the tone moved), **one per pane at a time** — when it
  lands it is installed whole (grid, cells, `shown` together) and the newest frame's
  keys are asked for next, so frames that passed meanwhile are skipped and dragging
  stays responsive during playback. A frame not resident is `request`ed; either way
  **the last surface stays up** (`stale` set; a status line only while there is none
  yet). `headless_settled` waits for `surfaces_settled` and an idle Compute worker. A closed source sends the pane back to its **form**
  (`computed`/`armed` off, source cleared). `recompute_pane` for a Surface
  (`recompute_surface`) only checks the source: nothing to compute,
  and `compute_sig` leaves the source's residency out (the frame key covers it).
- **Rendering — CPU, no 3D API.** Orthographic: rotate by the azimuth about z, tilt by
  the elevation — `sx = xr`, `sy = yr·sin el − z·cos el`, depth `yr` (`Projector`).
  **Painter's order without sorting**: on a height field seen orthographically, cells
  drawn row by row from the corner farthest from the camera (`far_first`: which corner
  depends only on the azimuth's quadrant) are already back to front, because a cell can
  only hide cells behind it along both axes (`cell_order`; the test checks it against
  an explicit depth sort in every quadrant). The fit reads only the footprint's
  half-diagonal and the elevation — never the azimuth — so turning never resizes it.
  The order holds from below too (negative elevation: the horizontal view direction is
  the same). `build_mesh`: 4 vertices per cell, the base colours times flat Lambert
  `0.4 + 0.6·max(0, n·l)` with a light fixed in the view at the upper-left, the normal
  turned toward the viewer (so the underside is lit from below). From below the light
  is the mirror image (through the base plane) of the one seen from as far above —
  a view-fixed light otherwise keeps coming from above at shallow angles under the
  surface and leaves the underside on its ambient alone. Holes are not drawn.
  `project_grid` and `build_mesh` run row-parallel on the CPU pool: each row of the
  painter's order is its own mesh, appended in that order.
  Centred, the `Projector` fits the height range `h_min..1` (`h_min` = −1). (The
  earlier Wire / Ridges looks were dropped; their token words are ignored.)
  **Drag budget**: while an **orbit**'s frames run over 40 ms the mesh drops to every
  n-th point (≈20 k), restored on release (`SurfaceView::coarse`). A pan never does:
  it only moves the projection origin, the same full mesh slides.
- **Pane** (`draw_surface_pane`, the Surface branch at the top of `draw_pane`):
  background `#0e0e0e`; base plate (z = 0) under the surface — an outline only when
  centred (the surface crosses it) or seen from below (drawn first, a fill could not
  hide the surface above it) — its two front edges over it; the value axis at
  the far corner over the height range (ticks by quarters, no labels); `x · 2 560 px`
  / `y · 1 706 px` monospace labels on the front edges; the stats zone **draped** over
  the surface in its orange (`surface::drape`) — over the pixels it covers on the
  *source* pane (`zone_quad`: the zone is viewer-aligned, so on a turned source its
  corners go back through `pane_orient`, per frame in the export), clipped to the
  footprint as a polygon; the **orbit indicator** (top-right,
  read-only axes + `az · el`); the **HUD** (bottom-left `Area`: Z slider + readout,
  the grid **slider** (1/1 → 1/32 by powers of two over `FACTORS`, showing the grid in
  use — Auto's too — until moved; steps finer than `finest_factor` allows are cut off:
  a fixed grid never exceeds `POINTS_MAX` = 2048² points, past which the mesh alone takes
  hundreds of MB and seconds to rebuild), Mean / Max / Min, *Centre on mean*, Reset — just Reset below 360 pt, where the
  indicator goes too). Header: `Surface · <source>`; footer: the
  **source's** size and value under the cursor, and `frame k/n` on the right.
- **Probe = shared cursor.** `hover_img_pos` answers for a Surface pane with
  `surface_hover`: `surface::pick` walks the last-painted cells front to back (reverse
  painter's order), each as the two triangles the mesh draws, and the barycentric hit
  maps back to the source pixel (`Grid::probe`: `Geom::pixel`, or under Max / Min the
  nearest point's extreme pixel, the probe dot snapping to that point). So hovering the surface drives the red
  cursor dot in every 2D pane, and the probe (dot, stem, `x · y` / `value` readout) sits
  exactly on the painted surface (`height_at` interpolates on the same triangles).
  Hovering a 2D pane shows the cursor's pixel on the surface the other way round.
- **Input.** Drag orbits (azimuth wraps, elevation −89°–89°: the camera can go under
  any surface, centred or not), Shift-drag pans, the wheel
  zooms about the pane centre, double-click off the surface (or Reset) → az 35°, el 32°,
  Z ×0.55, fitted. Ctrl-drag still reorders and Ctrl+wheel still steps the frame. The
  2D pan/zoom sync does not apply.
- **View command.** `compute:surface:<src>[:<opts>]`, `<opts>` the comma-separated
  non-default words of `SurfaceOpts::token` (`max`/`min`, `centred`, `g1`…`g32`,
  and the camera's `az`/`el`/`z`/`zm`/`px`/`py`). Unknown words — an older command's
  `wire`/`ridges`, `lut`, `zone` and `fr<N>` too — are ignored on replay.
- **Export = the current view** (§10): `surface_shapes` is the one list of shapes the
  pane paints (plate, axis, mesh, front edges, labels, draped zone — not the probe,
  indicator or HUD); `surface_draw` fits a fresh full-grid mesh into the export's
  cell exactly as the pane fits it (`surface_plot`: the cell less the chrome strips
  and the HUD's room), has egui tessellate the shapes at the output's pixels per
  point and `crate::raster` fill them over the **export's** background (0, not the
  pane's `#0e0e0e`). The Export panel's preview draws the same shapes, mapped into
  its box. **Per exported frame**: `frame_shapes` (plate and axis under the surface,
  front edges and labels over it) never depends on the heights, so it is laid out and
  tessellated once; each frame builds its grid, cells and mesh from the source frame
  then showing (`ExportSource::Surface`, its input mapped like a Compute pane's, the
  source's tone as it is now — a manual / global window kept, a per-frame one
  re-measured), drapes the zone and rasterises — the surface moves in an MP4 as it
  does live.
- **Synced view.** Surface panes in the **Geometry** sync share one camera (angles, Z,
  zoom, pan): a change on one (`draw_surface_pane`) is handed to the others
  (`share_surface_camera`); a pane joining the sync — re-synced, or newly computed —
  takes the shared one (`adopt_surface_camera`). An unsynced Surface keeps its own.
- **Invert Z** (HUD, right of the Z slider; `SurfaceOpts::inverted`, token word `inv`)
  turns the heights upside down within their range (`Cells::invert`: `1 − h`, `−h`
  centred), so a dip or dark feature stands up; it is part of the cells key.

**A sequence paired with a still** needs no special case: a still shows its only frame
at every timeline position, so it is applied to each frame of the sequence.

**Compute results are themselves sources**, so panes chain (mean of a sequence → subtract
that mean from the sequence). `compute_sources(idx, kind)` offers every pane *except* the
pane itself and anything that already reads it — `depends_on` walks the source graph, so a
cycle can't be selected; `compute_source_id` applies the same guard when a view command
replays sources by index.

Results are `f32` (default tone Linear, clip on). **Refresh is automatic** and has no
toggle: `refresh_auto_compute` compares `compute_sig` against `Compute.last_sig` each
update, iterating **to a fixed point** (bounded by the pane count). Since results land
asynchronously, a chain advances one level per landing: a pane **waits on its source**
(`waits_on_source`) while an upstream Compute pane has no result yet or a reduction on
its way — computing then would read its placeholder or the result about to be
replaced — and the upstream's landing bumps its `render_gen`, which moves the
downstream's signature. The signature folds in each
source's `render_gen` (bumped when a Compute result is rebuilt **or a file pane
reloads** — what propagates a recompute along a chain) and Scale target, plus the
source's resident count for a reduction, or for a binary op how each input maps the
timeline (synced, or pinned to which frame) — **not** the shown frame: moving along the
timeline only computes more of the existing sequence, while a changed signature rebuilds
it from scratch. A reduction reading a generated sequence that is still `filling` waits
too (`waits_on_source`) rather than re-reducing a growing stack every update.
Only an `armed` pane refreshes, so an unconfigured one keeps its form. `Source::Computed` makes the manager's Reload button recompute. A computed pane's header has **Modify** where a file pane has Auto-reload (`modify_compute`): back to the form with its mode and sources as they were, unarmed (nothing refreshes it until Compute is pressed again) and with its queued jobs cancelled, so none lands over the form.

**No black flash on recompute.** `recompute_pane` swaps in the new result media but
does **not** null `tex`; instead it bumps a per-pane data generation
(`Pane.render_gen`, folded into `tone_sig`). The stale front texture keeps showing
while `stage` re-renders the new data into a staged texture (off-thread for a large frame),
and the lock-step commit swaps it in when ready — so an auto-refreshing **Sub** pane
holds its last frame instead of blanking to black each time it recomputes (nulling
`tex` would blank a large/off-thread render until it lands).

**View-command round-trip.** A Compute pane re-emits in `view_command` as a
`compute:<kind>:<srcs>` positional token (`compute_token`), its sources given
as **pane indices** (0-based over the whole list) — so it keeps its slot and the
positional per-pane flags (`--tone`/`--tsync`/…) stay aligned. `cli::parse_compute_token`
turns it back into `cli::Input::Compute`; `commit_open` recreates the panes **in order**
(`add_configured_compute_pane`), then a second pass wires each source index → pane id and
recomputes (best-effort — a not-yet-resident source just leaves a status; the auto-refresh
recomputes once frames land), refusing any source index that would close a cycle. A pane
whose source is gone is skipped rather than emitting a dangling index. Older commands still
replay: `Reduce::from_token` accepts `diff` as an alias of `sub`, and a trailing `:auto` is
parsed and ignored. Because the transformations-sync flag is per-pane positional (`--tsync`), it now
round-trips for Compute panes too (they default un-synced). The token is deliberately
**not** prefixed with `@` — a leading `@` is PowerShell's splatting operator and would
silently drop the argument before it reached cim.

**`--tsync` is emitted whenever a per-pane transform flag is** (`--tone`/`--clip`/
`--share-clip`/`--detail`/`--rotate`), not only when a pane is unsynced. Each of those
flags makes `apply_view_state` *unsync* the panes it sets, so an all-synced session (where
`--tsync` is otherwise omitted as the default) would replay unsynced without it.

### 9.1 DAI — auxiliary per-image information (`dai.rs`, `app/dai.rs`)

Some media carry metadata beside the pixels: a **`.csv`** for a sequence (a free-form header
of any length, then the column names, then one row per image),
or a **`.yaml`/`.yml`** dictionary for a single image (also **`.dai`/`.dai2`**: the same
yaml under its own extension). **It is an opportunity, never an
error:** a media without one says nothing; a file that *matched* but couldn't be read sets
the transient `status` note (`status.dai_read_failed`), nothing more.

- **Matching** (`best_match`/`affinity`) is per media file, over the csv/yaml in its
  directory (listed once per directory): same stem best — a DAI name tagged `_dai`
  (`seqA.tif` → `seqA_dai.csv`) counts as the same name, just under an untagged one;
  the tag is set aside for every rule below too — then a DAI name whose
  **components** are a prefix of the media's (`seqA_variation.tif` → `seqA.csv`; longer
  prefix better), then the reverse. Just below the same name ranks a processed version's
  **raw** acquisition: `seq.versionA.tif` → `seq.raw.csv` (the last dotted part replaced
  by `raw`). Components split on `_ - . space` and at letter↔digit
  changes, case-insensitively; `seqA_1` vs `seqA_2` never match. On equal affinity a
  multi-frame media prefers the csv, a still the yaml.
  **When nothing in its own folder matches**, a file named `img_<name>` looks in a
  `DAI` folder **beside its folder** (`shots/img_car.tif` → `DAI/dai_car.csv`;
  `dai::Rule::Sibling`): the `img_` / `dai_` prefixes (any case) are set aside and the
  rest compared by the same rules, so one `dai_car.csv` also covers a run of
  `img_car_0001.tif`, …. Files without the prefix never look there.
  **When neither matches and the file is behind a symbolic link** (its own, or a
  folder's on the way), both rules are tried again on the **resolved** path
  (`dai::Links::target`: one `lstat` per file, each folder canonicalized once) — its
  target's name, in its target's folder. A DAI found where the file is named always
  wins; the link is never followed then. A csv found this way counts its first file by
  the targets' names too.
- **Binding** (`Binding`): a yaml is a `Record` for every page of its file; a csv is `Rows`
  counted from page 0 of the **first of the media's files its name fits** — so one csv
  beside a numbered run or a folder covers the whole run (row = global frame − that
  file's start, via `Media::locate_file`), and a csv per file covers its own pages.
  `Dai::row_of(media, frame)` is the one lookup.
- **The model is the whole file**, typed (`Table { columns, rows: Vec<Vec<Value>> }`,
  `Value = Empty | Int | Float | Text`, decimal comma accepted in a csv, NaN/inf kept;
  nested yaml keys flattened `a.b`, sequences kept as text). **No booleans, on purpose:**
  some columns flag with 0/1 and others are ints that only ever hold 0 and 1, which can't
  be told apart — so `0`/`1` are ints and `true`/`false` text. A column's `ColType` is the
  widest of its cells (Empty < Int < Float < Text; empty cells don't count), and
  `Dai::columns` merges same-named columns across the media's tables (a csv per file, a
  yaml per image); `Dai::value(media, frame, col)` reads one. The yaml parser is a small
  hand-written subset (no YAML dependency).
- **The DAI window** (`app/dai_panel.rs`, tool rail's **DAI**, shown while any pane has DAI;
  `Action::ToggleDai`, default `Z` — Fit has no default key any more (`X` went to
  Settings), and a saved config with Fit on `Z` keeps it, leaving the DAI window unbound
  since `migrate` never takes a key in use)
  follows `current` and keeps the selected columns **by name**, so switching to a media
  with the same layout keeps them. The column search has a cross inside its right end that clears
  it. **A click previews, a pin keeps** (`DaiPanel::preview` / `columns`): a plain click
  shows the column in the one *preview* lane (table column), which the next click
  replaces, so columns can be flipped through quickly; Ctrl+click, a double-click or the
  row's painted pin (`pin_button`) **pins** it, and a plain click never removes a pinned
  column (with nothing pinned it is the old single-column view). The preview comes last,
  outlined dashed (`PREVIEW_LINE`, italic in the list); each lane (at the top left of
  its gutter) and each table header has a pin (`paint_pin`) that pins / unpins; dragging the preview
  lane among the pinned pins it there (`drop_lane`); **Unpin all** in the toolbar. In
  the search field Up / Down move the preview along the list, Enter previews the best
  match, Ctrl+Enter pins it. The filter's conditions are the pinned columns' (the preview
  shows greyed with *Pin to filter*). The pinned columns stand side
  by side (sticky header, horizontal scroll for many, truncated cells with the full value
  on hover), the graph **stacks a lane per numeric column** in selection order — each
  lane on its own y range (its values in view), so columns of wildly different scales
  stay readable, all on one frame axis with one playhead, one hover line, and a
  `#frame value` readout per lane (the hovered frame, else the playhead's). Lanes are
  at least `LANE_MIN_H` tall; more scroll by the scrollbar only (the wheel zooms). A
  lane's gutter (the strip left of its plot, under its y labels, with a ⠿ grip at its
  left edge) drags it onto another (`move_column`: it takes that lane's place, in
  `columns`, so the table follows). The drag is live: the held lane follows the pointer,
  drawn last with an accent outline, the others slide (`LANE_GLIDE`, egui's
  `animate_value_with_time` keyed by column name) to the slots the drop would give them
  (`preview_slot`, tested to equal `move_column`'s order), and the open slot is tinted.
  After the drop they glide into place until `lane_settle`; otherwise they snap, so a
  resize never lags. Every lane draws the same line colour: the media
  palette keeps meaning "this pane". A **text** column graphs as **categories** (`Series::cats`): its distinct values on
  the lane's y axis, alphabetical (case aside), the ones meaning *nothing* — `NONE`, `0`,
  `FAUX`, `FALSE`, `AUCUNE`, `NON`, quoted or not, any case (`is_null_category`) — first, at 0
  (`categories`); each frame plots its category's index, the axis labels are the names
  (elided to the gutter, every k-th when they don't fit) and the readout gives the name. A
  column of more than `MAX_CATEGORIES` (40) distinct texts stays in the table (the lane says
  so); only a column without values is left out of the graph. A button at the middle of the list/view divider (`divider`) folds the
  column list away (`list_hidden`), the same one on the right unfolds the
  **filter** (`filter_open`, folded at first). Both sides slide (`FOLD_SECS`): laid out at full
  width against their divider and clipped, never squeezed, the view taking the rest. Beside
  the open filter the view's toolbar leaves out what the filter already says, and wraps.
  **Follow** keeps the view on the current
  frame — the table scrolls to it whenever it moves (`followed`), a zoomed graph keeps its
  width centred on it (wheel zoom and a selection then centre on the playhead too); a
  drag-pan of the graph or a wheel over the table turns it off. The column list is filtered and ranked by
  `dai::fuzzy_score` (best *alignment*, word starts and runs score up). A numeric column
  graphs over `Dai::span` frames (the known length, or a lone file's csv row count when
  longer — those rows are still its pages): wheel zooms x about the cursor (over the
  plots and the frame axis), and over a lane's y labels zooms **that lane's y axis only**
  about the cursor (`DaiPanel::y_zoom`, by column name; the others fit the values in view),
  drag pans, right-drag / Shift+drag zooms to a part, **Reset graph** resets both
  (`x_range = None` — also reached by zooming fully out — and every lane's y zoom), more frames than pixels draw a per-column min/max
  envelope (`envelope`; each column also reaches the frame before it, so a steep line has
  no holes between columns), painted as one quad per column in a single mesh — not as line
  segments, whose ends egui snaps to the pixel grid: a flat column's one-point segment
  collapsed to nothing at 125 % scaling (`a_flat_line_has_no_holes_at_any_scale` renders it). Each lane's series is cached per (pane, `Dai::uid`, column, span); only a new key is built. The table is
  virtualised (`show_rows`). Clicking a frame in either jumps there through `dai_jump`:
  a `fast_jump` past the frontier, then the transport / pane-own / shared seek — offsets,
  never a decode sweep. While such a seek rides the frontier (`pending_seek`), a red
  **Cancel seek** button after the Filter toggle drops it, the timeline staying put.
- **The DAI filter** (`app/dai_filter.rs`): a condition per selected column, all of them to
  pass; the player and Next / Prev then stop on the passing frames only. Conditions are kept
  by column **name** (`conds`); a deselected column's rests until selected again. By column:
  limits (`Kind::Range`, **Inside** or **Outside** them; Outside with one limit typed makes the
  ± pair), a pick of values (an int or text of at most `MAX_VALUES` distinct ones) or a text to
  contain. A missing or non-numeric value never passes a condition.
  - *Whose:* `dai_filter_pane` — the transport's own pane when it is unsynced, else the focused
    one, the Control, then any shown sequence with DAI on the shared timeline.
  - *When:* `refresh_dai_filter` runs in `tick` before anything steps the timeline. It asks
    `Workers::dai_filter` when the conditions, columns, DAI or known length changed, **one job
    a pane at a time**: newest-wins would starve while a limit is dragged. The last answer
    stays in use meanwhile. Only the frames' rows (`Dai::locate`, which needs the media) are
    found on the UI thread, once per discovered frame.
  - *Frontier:* a csv may say which frames pass before they are discovered, so a step past the
    frontier seeks there; during playback `ensure_lookahead` walks on from the frontier while
    few known frames pass, or a long gap would hold it forever.
  - *Still reachable:* clicking or typing a frame the filter keeps out goes there; an export
    ignores the filter.
  - *Shown:* the passing runs tinted and the line grey elsewhere (graph), tinted rows and
    dimmed others (table), the kept-out frames dimmed in the scrubber like those outside the
    loop. Runs under a pixel apart merge (`Pass::spans`). A limit is a dashed line, dragged on
    the graph. The **Filter** toggle (window toolbar, and the frame bar once a condition is
    set, as the window may be closed) switches it off and keeps the conditions.
- **Off the UI thread:** `DaiLoader` (one worker, the `OffsetScanner` pattern) is given the
  pane's **paths** only; a `worker::KeyedWorker`, so only the answer to a pane's latest
  request lands (`in_flight` says one is pending), requested by `add_pane` and `reload` (a re-listed folder may bring new
  files). A reload keeps the old DAI until the new one lands, so the rotation doesn't flick.
  Headless export waits for every lookup (`headless_settled`).
- **Lazy:** a media may have thousands of DAI files (a yaml per image), so a lookup is shown
  as it reads. `dai::load_with` reads the file holding the shown frame first (`LoadJob.start`),
  then the rest, building the `Dai` a table at a time (`push_table` / `bind`; a file not read
  yet is `Binding::None`, `Dai::pending` counts them, tables are `Arc`-shared) and handing a
  `snapshot` to the job's `dai::Progress` right after the first file with DAI, then at most
  every `PUBLISH_EVERY` (250 ms). `pump_dai` installs the newest snapshot on a pane that had
  no DAI when asked (`Workers::dai_progress`, the bool) — so the rotation applies at once and
  the DAI window's table / graphs fill in as more lands (its series cache keys on `Dai::uid`,
  unique per snapshot, not the `Arc` address the next one may reuse). A newer request, or the
  pane closing, drops the old `Progress`, and the lookup stops once it is the only holder.
  The toolbar note then reads *Loading DAI (name)… done/total files*.
  While a lookup runs longer than `DAI_NOTE_DELAY` (0.3 s), the toolbar's top-right shows
  a spinner and *Loading DAI (name)…* (`dai_loading_note`, `CimApp.dai_wait_since`) —
  outside the TTL'd `status`, so it lasts as long as the load, and delayed so the usual
  instant "no DAI here" lookup never flashes it.
- **Reading:** bytes are decoded by `decode_text` — UTF-16 (BOM, or detected from its NUL
  bytes: Windows "Unicode" exports), UTF-8, else Latin-1. The csv header (`csv_header`) is
  the first `;` line **as wide as the data** (field count without trailing empties, the
  data's being the most common width) — a preamble line can hold a `;` too
  (`Date;2024-…`), which "the first `;` line" took for the column names.
- **Used for:** the camera rotation, **radians**, applied as given (§9, *DAI camera
  rotation*). The column's *name* is not in the source: `proprietary.yaml` lists the csv
  columns / yaml keys to try, in order, matched trimmed and case-insensitively; without it
  no column is a rotation. A missing, empty or non-finite cell adds 0 for that frame.
  **The column can be picked** per pane (`Pane.dai_column`, by name, for the session — not in
  the view command, so a replay reads the default):
  the button right of **with DAI** names the column in use and opens a small picker under
  it (`draw_rotation_column_button`) — a search field over the DAI's numeric columns ranked
  by `dai::fuzzy_score`, a few rows at a time, the default first; Enter takes the best
  match, Escape or a click elsewhere closes it. The row shows whenever the DAI has a numeric
  column, so a build without `proprietary.yaml` can still pick one. `Dai::rotation_deg` /
  `has_rotation` take the column (`None` = the default), so the pane, the Compute panes
  turning with it, Measure (its zone key) and the export all read the same one. A picked
  column the DAI doesn't have (another media's, a reload's new file) falls back to the
  default (`app::dai::dai_column`) rather than turning by nothing.
- **Gaps are per file.** A folder where some images have no DAI file binds those to
  `Binding::None` and the rest as usual. `row_of` places a frame by its own file only: a
  frame a multi-file media can't place yet (a concatenation not discovered that far)
  has *no* DAI — it used to fall back to the first file's
  (`images_without_dai_leave_the_others_theirs`) — **unless the csvs place it**
  (`Dai::predict`): no headers are read for that, each csv's rows are the frames of the
  files it covers in order (a csv per file = that file's page count, one for the run =
  every frame), up to the first file bound otherwise (no DAI, a yaml, not read yet). So a
  `%0Xu` run of TIFFs shows its whole DAI at once, `span` covers it (`predicted_len`), and
  a click on a frame not discovered yet seeks there by header probes (Cancel seek stops
  it). Not once the media's real end is known; a discovered frame is placed by its own
  file (`csvs_place_the_frames_not_discovered_yet`). Likewise the yaml subset **skips** lines
  past it (a list of mappings, a block scalar) rather than failing the file, and errors
  only when nothing at all is `key: value`.
- **Named by hand** (`--dai [N=]PATH`, `Pane.dai_file`, kept across reloads): `load_file`
  binds that one file to the whole media — csv row `k` = frame `k` across all its files,
  a yaml for every frame — instead of the lookup by name; without `N=` it is every
  media's. A named file that can't be read is reported, unlike the lookup's silence. The
  view command emits one `--dai PATH` when every media shares it, else one per pane.
- **Directory:** `dai_dir` — the file's own folder, or `.` for a bare file name, whose
  parent is the *empty* path, which `read_dir` refuses (`cim seq.tif` from the file's own
  folder never found its DAI before this).

---

## 10. Export (`export.rs` + `app/export_ui.rs`)

> **The export replicates the view exactly.** This is the rule every change in this
> section answers to: what an exported frame shows must be what the panes showed at
> that timeline position — same pixels, same tone, same geometry, same per-frame
> behaviour. The view command is the other half of it: it captures the viewpoint
> precisely enough to reproduce a session, so *view command → replay → export* has to
> land on the same image as exporting the live session did.
>
> Practically that means: **never re-implement the view's behaviour on the export
> side.** Where the two need the same maths, they call the same function — the tone
> tail is one `imageproc::PaneOps::render_display` (§7), the Compute op is
> `media::combine_frames`, and everything about *tone bounds and frame choice* is
> `crate::tone` (§2): `frame_bounds`, `stretch`, `uses_colormap`
> and `synced_index` each have exactly one definition, called by
> `own_tone_curve`/`stage`/`frame_disp`/`stage_target` on the view side and by
> `ExportPane`/`ControlBounds` on the export side. The *region precedence* (export
> crop → pinned stats region → whole frame) is likewise one method,
> `CimApp::tone_region`, whose result the export snapshots into `ExportPane.region`
> rather than restating.
>
> These were all hand-written mirrors once, and the mirrors did drift — a
> region-pinned pane had no region on the export side at all, so it exported with
> whole-frame bounds while displaying region ones, and a size-mismatched overlay
> was stretched into the video while the view refused to draw it. Both are now
> pinned by tests (§16). Where the export *cannot* reproduce something (a reduction over
> whatever frames happen to be **resident**), it snapshots the live result instead of
> approximating it. And where the live view is dynamic, the plan must be dynamic too:
> Share-clip bounds and Compute results are recomputed **per exported frame**, never
> frozen on the frame that was on screen when Export was pressed. The parity tests
> (§16) are what hold this — extend them with any new pane behaviour.

The app builds a self-contained **`ExportPlan`** (snapshot of layout, views, clip,
sources, frame range) decoupled from live state, composites each output frame on the
CPU, and either pipes raw RGBA to the `ffmpeg` CLI (**MP4**, H.264/libx264) or writes a
single frame as a **still** (`export::save_image`). Because the plan is a snapshot, the
video compose+encode loop runs on a **worker thread** — the UI stays responsive and
interaction can't corrupt the export. The output **format is chosen by the file
extension** (`export_format`), which **opening the panel** points at the media
(`toggle_export` → `name_for_format`): `.mp4` when any exported pane is a sequence (or a
Compute pane spanning several frames), `.png` when they're all stills — keeping the stem,
and an extension already of the right kind (`.jpg`). A bare name or `.mp4` → video; `.png`/`.jpg`/`.jpeg` → a
still of the frame currently on screen (`export_still_image`, composed inline — one
frame is cheap).

**No background in the output.** With no crop, the export region is the image **content**
on screen, not the full view (`content_region`): panning/zooming so the view shows part
image + part background no longer exports that background. Single/AB take the visible
image rect (`pane_content_in` = `image_rect ∩ area`); **Grid packs each pane's content
flush** (`packed_grid`, per-column widths / per-row heights) so there are no gaps
*between* panes either. An image smaller than its slot (its column wider or its row
taller, set by a bigger pane) is **centred** in the slot, so the background left
around it is balanced on opposite sides rather than all on its right / below it.
Grid decouples each cell's composition slot from its view
reference — `GridCell { place, area, content }`: a point in `place` is remapped into the
`content` sub-rect (same size) before the pane's `view` samples it, so a flush slot still
reads the right pixels. Any still is additionally `crop_to_content`-trimmed.
**The background is 0** (`export::BG`): composed as `BG` with alpha 0 — the flag
`crop_to_content` trims the outer background by — and written opaque: MP4 (`yuv420p`)
and TIFF drop the alpha, a JPEG is flattened onto it (`flatten`). A **PNG** is the
exception, by choice: its *Background* row (`ExportSettings::png_transparent`,
**Transparent** by default, `--png-bg transparent|black`) keeps that area fully
transparent, or flattens it to black like the rest.
**The panel shows only the chosen format's settings** (by the name's extension,
`export_ext`): MP4 its compression (CRF) and frame rate, JPEG its **quality**
(`jpeg_quality`, 1–100, default 90, `--jpeg-quality`), PNG its background, and TIFF
none — it is written uncompressed and has no frame rate. `save_image` takes them as
`StillOptions`. **The output format is validated** by extension
(`.mp4`/`.png`/`.jpg`/`.jpeg`, or none → MP4); any other extension (e.g. a stray dot in
`clip.v2`) is rejected instead of handed to ffmpeg with an unusable name.

- **A Compute pane exports as a live computation.** A binary (`Add`/`Sub`) Compute
  pane becomes an `ExportSource::Computed { kind, a, b }` over its two inputs' own
  export sources, and `decode_source` re-runs `media::combine_frames` — the very
  function the live pane calls — for **every exported frame**. So a sequence minus a
  still animates in the MP4 exactly as it does on screen, instead of freezing on the
  result that happened to be showing. Each input is a `SourceInput`: a source, its own
  persistent reader, and the `(count, sync_temporal, own_frame)` triple that `src_index`
  maps `t` through — the export mirror of `frame_disp`, which is what makes a **still
  pair with each frame of a sequence**. Inputs are `ExportSource`s themselves, so a
  Compute pane reading another Compute pane nests. `export_timeline(idx)` gives a
  Compute pane the span of its longest input (and `sync_temporal = true`) so `t` passes
  through to the inputs; without it a one-frame Compute media would map every `t` to
  frame 0 and the video would hold one image.
  The **reductions** (mean/median/std) deliberately *don't* go this route: they reduce whatever
  frames are **resident**, a property of the live cache that the export can't reproduce,
  so the plan snapshots the on-screen result as a `Still` — which is exactly what the
  view shows (and, being constant across the timeline, loses nothing).
- **A Surface pane exports as its current view** (§9 "Surface"): there is no image
  to sample, so `export_pane_in` draws it — the pane's own shapes, rasterised on the
  CPU (`surface_draw`, `crate::raster`), **redrawn for each exported frame** from the
  frame its source shows then (`ExportSource::Surface`; `export_timeline` spans it
  like a Compute pane) — into a frame covering the cell the layout
  samples it through (packed grid cell, whole area, or crop cell), at the output's
  pixels per composition unit so it lands 1:1, with an identity tone (`window` =
  `Curve::linear(0, 255)`) and a view mapping that cell onto the still. A crop does
  not crop it (there is no image space to crop): the surface is refitted into the
  crop-sized cell. Its **content** (`pane_content_in` → `surface_content`) is the part
  of the cell it draws in — the bounds of `surface_shapes` and the projected points,
  labels at an estimate of their size (no fonts there), plus `CONTENT_MARGIN` — so,
  like an image, it exports without the empty background a tall or wide pane leaves
  around it: a Grid row beside a short image is no taller than the surface needs. A
  surface is a still of the frame shown — the export's frames don't re-run it.
- **TIFF** (`.tif`/`.tiff`) runs the video path (range, worker thread) with a
  `TiffWriter` in place of the ffmpeg `Encoder` — both are `export::FrameSink`s, which
  `run_export` drives. One page per frame: a one-frame range is a single image
  (`crop_to_content`-trimmed like a still), a longer one a multi-page stack at the full
  output size. A page whose pixels are all grey is written **single-channel** (`H×W`, so
  a stack reads as `N×H×W`), else RGB — decided per page. Uncompressed, BigTIFF past ~2 GiB of raw
  pixels. `name_for_format` keeps a `.tif` for either kind.
  **Depth is the highest precision among the exported views** (`export_wide`): 16 bits
  per channel when any participating pane's source is deeper than 8 bits or runs the
  operators, else 8. Still the *view* (tone, operators, overlay, labels), not the raw
  samples — just without the 8-bit rounding. `ExportPlan::set_wide` makes each pane render
  through `PaneOps::render_display16` (the operators' 16-bit buffer before its downscale,
  or `FrameData::render_rgb_u16_lut` — the same `map16` the operator input uses; a
  Colormap palette is widened ×257), and `compose16` composites it. The compositor is
  **one generic body** over `export::Channel` (`u8` / `u16`) — sampling, overlay and
  label blending are shared, with 8-bit values scaled ×257 — and `run_export` hands
  either depth to its `FrameSink` as a `Composite`.
- **Tone is the pane's, never the crop's.** `ExportPane::render` takes bounds from
  `frame_bounds` on the **full** frame (plus `tone_region`'s region), and a pane whose
  operators run (`ops_active`) renders the **whole** frame rather than its sampled box —
  LUT_ALPHA's auto-contrast is over its input, so feeding it the visible crop made a
  zoomed-in export differ from the classic view. Plain renders still render only the box.
- `ExportPane` holds a snapshot view/clip/source plus its **own reader**
  (`ExportReader = Tiff(SeqReader) | Video(VideoReader)`) and a 1-frame
  decode+render cache. A pane's **mask overlay** is snapshotted too
  (`set_overlay` + `blend_overlay`), so overlays appear in the video. `ExportSource =
  Still | Seq { path } | Files { paths } | Concat { files, map } | Video { path }`
  (a video export walks the timeline forward, so the streaming reader's
  sequential path dominates).
- **Region-limited render pipeline.** `compose` runs in two phases: **(1) `decode`** every
  pane's source frame (so all sizes are known), then **(2) `render`** each pane on **only
  the cropped region**. With several panes both phases run the panes on **scoped threads
  in parallel** (each `ExportPane` is fully independent — own reader, operator instances,
  caches), so a grid export is paced by its slowest pane; a single pane runs inline. `ExportPlan::pane_boxes` computes, per pane, the axis-aligned
  bounding box *in the unrotated source image* of the pixels the output actually samples —
  by mapping the four corners of that pane's composition rectangle through
  `view.screen_to_img` + `unrotate` (the map is a pure affine, so the corner bound is exact
  for **any rotation**; a rotated crop yields the tight source rectangle covering its rotated
  region). `render` then `FrameData::crop`s to that box and runs the **whole** tone pipeline
  — LUT bounds (`clip_bounds`/`display_bounds`), the LUT render — on just that sub-frame, so a small crop never processes the full image. The
  **operators** are the exception: they render the whole frame (see "Tone is the pane's"
  above), and the bounds always come from the full frame. A full-frame box skips
  the copy (no regression for a full-view export); `cur_origin`/`cur_render_size` offset the
  sample lookup into the cropped buffer, while `cur_size` (full frame) still anchors the
  rotation centre and overlay mapping. A pane the output never samples isn't rendered at all.
- `ExportLayout = Grid(Vec<GridCell>) | Single | Ab`. `ExportPlan.compose(t)` maps each
  output pixel back through the pane's view (Grid via `GridCell`'s place→content remap),
  sampling **nearest** — upscaling to a larger output just replicates source pixels, never
  blends them. `start` offsets so output frame `t` = timeline `start+t`.
- **The resample runs across cores** (rayon, past `export::PAR_MIN_PX` = 16k output px;
  ~3.4× on 4 cores at 1080p). By then the panes are rendered, so every output pixel is an
  independent read — the buffer splits by **row** (`par_chunks_mut(w * 4)`). `ExportPane`
  itself is **not `Sync`** (it owns its `imageproc::Instance` operators, `Send`-only by
  design, plus its reader), so the loop borrows a `PaneSampler` per pane instead: just the
  rendered buffer plus the geometry sampling needs. `PaneSampler` owns `unrotate` /
  `sample` / `sample_base` / `blend_overlay`, and `pane_boxes` maps corners through it too,
  so there is a single sampling implementation. `export_matches_the_lut_render_however_it_splits`
  pins the split against the LUT render at several thread counts.
- **Region crop** is chosen in image space ("Select…" forces Single and **hides the Export
  window** until the selection ends — `draw_export` returns early while `selecting`, so the
  whole image is reachable; a hint banner at the top of the view, drawn by `region_overlay`,
  says to right-drag, and **Escape** abandons it via `cancel_region_select`): a **right-drag**
  draws the crop (secondary-button edge detection in `region_overlay`, like the stats
  region) while **left-drag pans and the wheel zooms** so the user can move around first;
  `screen_rect_to_image` on release maps it to image space, applied to every pane as a
  cell of exactly the crop's pixel size. Closing the panel mid-selection (the toolbar
  toggle, the window's ✕ — or Escape while it is hidden) runs `cancel_region_select`, which clears
  `selecting_region` and restores the forced-Single mode — otherwise the flag stays
  stuck true and keeps suppressing pane interaction (rotate / reorder / focus).
  Once chosen, the region can be **edited on the image** — by `canvas/region_edit.rs`
  (`region_edit`, `EditTarget::Export`), which the stats region shares (§9): its edges and
  corners are drag handles (`region_handles` — whole image pixels, held inside the image on
  an unrotated pane, the live rect in `RegionEdit::resize` (`Export::edit`) and committed to
  `region` on release so the crop-keyed tone bounds re-render once), a **left-drag inside**
  moves it whole (grab offset in `RegionEdit::grab`, same commit-on-release; left-drag
  outside still pans), and a **W × H px** box at its top-left corner (`region_size_box`)
  sets the size exactly with the top-left corner held. Right of the size is the crop's
  **Global / Local** LUT switch (`Export::local`, default **Global**): Local computes every
  non-full-range pane's tone over the crop (`tone_region`, §7), live and in the export;
  Global keeps the whole-image tone, so the crop exports with the contrast the full view
  shows.
- **Frame range:** "all", else an inclusive start–end `RangeSlider` (both ends on one rail, each typeable); **"Use loop range"** adopts the
  playback window as is, both ends inclusive (loop `[20, 40]` → the 21 frames it plays).
  A warning appears only when the **selected range** isn't fully discovered yet
  (`export_range_incomplete` — an explicit sub-range whose frames every participating
  sequence has already found needs no loading, so no warning even if some tail is still
  undiscovered). The warning (width-capped so it never widens the window past the
  preview) offers a single **Load frames** button (`load_offsets` — headers only, which is
  all export needs: the length, not resident frames) and a **Stop** while running. (The
  frame bar keeps the full **Load all** / **Load offsets** pair; the export panel doesn't
  need "Load all" since the encoder reads pixels from disk itself — `export_load_pending`
  and its cache-too-small `warn_popup` remain wired to the frame-bar path.)
- Output filename typed in the panel, written to the **cwd**. For video `start_export`
  spawns `run_export` on a **worker thread**, sharing an `AtomicUsize` progress +
  `AtomicBool` cancel; `export_tick` just polls it each update, relaying cancel and
  joining the thread for the final outcome (`ExportOutcome`). Inside `run_export` the
  compose and encode are **pipelined**: a second thread owns the plan and composes
  frames into a bounded `sync_channel(1)` (double-buffer — at most two frames in
  flight) while `run_export` writes them to ffmpeg, so frame `t+1` composes during the
  encode of `t` and the export runs at the slower stage's pace, not their sum. On any
  early exit the receiver is dropped before the join so a composer blocked in `send`
  can't deadlock. A still skips all that and saves synchronously.
- **Command / Import settings — the export as a command line.** The panel's
  **Command** button copies `export_command`: the view command at full precision
  (`view_command_parts(exact = true)` — unrounded zoom/centre/rotation/split, and
  `--cols`, whose default is a *setting* the replaying machine may have changed),
  plus **every** export setting (`--export-layout/-region/-lut/-frames/-height`,
  `--fps`, `--crf`, the label flags, `--parents`), the stats region, the image
  area the view is relative to (`--canvas W,H,PPP` = `last_area` + `ppp`) and
  `--export OUT` (resolved like `start_export`, via `export_path`). `main` sees
  `--export` and runs `app::headless::run` **instead of a window**: `CimApp` is
  built on a bare `egui::Context` (`with_context` — `new` only adds the GPU state
  and the startup cloak), chrome hidden so `last_area` is the canvas, and driven
  through the same `CimApp::frame` the window's `App::ui` calls — open, discover the
  range (`load_offsets`), settle (`headless_settled`: no seek, pools idle, every
  exported pane's shown frame resident), then `start_export` inside a pass (labels
  need the pass's fonts). `headless` also stops config autosave and auto-confirms
  the many-sequences gate. Exit code 0/1/2 (written / failed / bad command); a
  release build `AttachConsole`s so progress prints in the launching terminal.
  Adding **`--open`** to such a command launches the window instead: everything
  applies as usual (`commit_open` → `apply_view_state` → `apply_export_args`) and
  the Export panel opens on those settings (`Export.show`), to adjust them before
  exporting by hand. `--canvas` is not applied in a window, so an *uncropped* export
  follows the window's own size from there.
  **Import settings** reads the clipboard (`arboard` — egui only gets text on a
  paste keystroke), parses it with `cli::parse_command` (the same `parse_flag` a
  launch uses; positional inputs are only counted, to warn on a mismatch) and
  `apply_view_state`s it onto the open media; export flags given at launch
  without `--export` pre-fill the panel the same way (`Export.primed` keeps the
  layout/name when the panel opens). `export_command_replays_to_the_same_pixels`
  (§16) pins the round trip.
- **Media names burnt into the output ("Add names").** The panel's toggle
  (`Export.labels_on`) draws one text label per media in every layout and both formats.
  The text **is the pane's name**: each field edits `Pane.custom_name` exactly as a
  header rename does (`rename_from_label` — blank, or the un-renamed name with or without
  its extension, clears it), so renaming a label renames the media everywhere. The field
  keeps its own buffer (egui temp data) while focused so clearing it mid-edit doesn't snap
  back to the default. The fields are listed under the toggle (at most **6** shown,
  the rest in a solid-bar `ScrollArea`, so many media can't push the Export button off the
  window) and showing the
  media's own name **without its file extension** until renamed (`label_text` / `strip_extension`, which
  keeps a decorated tail such as a JPEG 2000 `(1/8)` or a sequence token's `,START,END`); colour, size, optional background box, 9-way position
  (`LabelAnchor`) and margin are **one global `LabelStyle`** shared by every label. The
  per-format settings (CRF, fps, JPEG quality, PNG background), the names toggle and the `LabelStyle` are **persisted** as
  `Config::export` (`ExportSettings`, §12) and edited there directly; the region, range,
  file name and output height stay runtime-only.
  Labels are **rasterized once at plan time** on the UI thread (`export_ui::rasterize_label`)
  through **egui's own font atlas** — laying the text out adds its glyphs to the atlas, then
  `Fonts::image()` gives the coverage bitmap the glyph `uv_rect`s index into — producing a
  `LabelBitmap` (plain alpha). Asking for a font size of `size_px / pixels_per_point`
  *points* makes the atlas glyphs exactly `size_px` **pixels** tall, so the blit is 1:1.
  Only the finished bitmaps ride into the `ExportPlan` (`labels`, index-aligned with
  `panes`), so no egui font type crosses to the worker thread.
  `ExportPlan::draw_labels` blends them at the **end of `compose`**, in **output-pixel**
  space (after the resample — so text is crisp and its size is independent of zoom, output
  height and composition scale), into the rect `label_rects` gives each pane: its grid slot,
  the single image area, or its half of the A/B wipe. The blend (`blend_px`) is **egui's
  own**: label colours are premultiplied `Color32`s (linear-space premultiplied, as the
  picker stores them) composited in gamma space as `dst·(1 − a·cov) + c·cov`, so a
  translucent box or text matches the preview — applying the alpha a second time made a
  coloured background fainter in the output. Labelled pixels are forced **opaque**
  so a still's `crop_to_content` never trims a label off. Because this lives in `compose`,
  MP4, still, and all three layouts get it with no per-path code.
  Beside the panel is a **preview** — a window of its own (`draw_export_preview_window`, an
  `Area` docked to the panel's right edge, or its left when there's no room, top-aligned,
  margin-free so the image runs to its edges, hidden while the panel is collapsed), under a
  *Preview* header holding the media picker. (As a column inside the resizable panel it left
  a wide gap between settings and preview.) It shows the chosen media's live texture, **turned by `pane_theta`** about the image centre exactly as `ExportPane`'s
  `unrotate` turns the export (the whole image drawn rotated and clipped to the cell; its
  corners are **black** background, as in the output — unturned, the image fills the box), with — when Add names is on — the label drawn by
  the ordinary egui painter using the same anchor/margin/padding maths scaled by the
  preview's share of the output height — a faithful mock, not a re-run of the compositor.
  Its geometry comes from **`preview_geom(idx)` → `PreviewGeom`**, the live mirror of
  `label_rects`, in composition space: the pane's **label rect** (its packed grid cell /
  the single image area / its side of the A/B wipe), the part of that rect its **image**
  covers, and the **image-space rect** drawn there. The preview box *is* the label rect,
  so the anchor/margin/padding maths below it is the compositor's, unscaled.
  Two things must go through that rect, and both were once wrong by taking the whole
  canvas instead:
  - the **box shape** — a Grid pane measured against `last_area` comes out too wide by the
    column count (the height looks right, since one row spans the canvas), so it drifts
    with the window size and `max_columns`;
  - the **label scale** — `size_px`, `margin` and `bg_pad` are in **output pixels**, and
    the cell is a *fraction* of the output, so the conversion is
    `rect.height() / label.height() × region.height() / out_h` (preview-per-composition ×
    composition-per-output). Dividing by `out_h` alone undersizes the text and its margins
    by the **row count** in a multi-row grid. `grid_labels_are_anchored_inside_their_own_cell`
    (§16) pins the compositor half of that.

  A/B is the one layout where the image doesn't fill the label rect: both sides map through
  the **whole** area (`draw_ab_side` only *clips* to the half), so a side can be part
  background — `PreviewGeom::image` is that sub-rect, and re-centring the image inside the
  half (`pane_content_in(idx, half)`) would be wrong.

---

## 11. CLI (`cli.rs`) & entry (`main.rs`)

`main` → `cli::parse` → `Cli::Run { paths, view }` or `Cli::Exit(code)`. On `Run`,
`main` applies the CPU / JPEG 2000 budgets and starts an `app::Preload` for the inputs
**before** creating the window: eframe's window + GL setup takes ~150 ms, and the first
frames decode during it (one rayon job per input, each with its first frame decoded and
its default bounds computed — `media::load_ready`). `CimApp::new` receives the config and
the preload; `poll_opening` adds the panes when it finishes, and the view state waits in
`pending_view` until then. Drops and the file dialog go through the same `Preload`, so
opening never blocks the UI thread.
If the command line named media and **none** of them opened (every input failed), the app
quits once the error popup is dismissed (`startup_open` → `quit_on_dismiss`, set by
`poll_opening` for the first open to land); a bare `cim` with no inputs still starts empty.

- `-h/--help`, `-V/--version`.
- **Export flags** (`ExportArgs`, in `ViewState.export`; §10): `--export OUT` runs the
  export windowless and exits (`--open` launches the window instead, Export panel
  open on those settings); the rest (`--export-*`, `--fps`, `--crf`, `--label-*`,
  `--parents`, `--canvas`) fill the export settings. Every view/export flag goes
  through one `parse_flag`, shared with `parse_command` (Import settings), which
  splits text with `split_command` (double/single quotes, `\"`, other backslashes
  literal, a PowerShell `&` dropped).
- **View-state flags** (`ViewState`, 0-based, optional): `--mode`, `--cols`,
  `--zoom`, `--center X,Y`, `--frame`, `--pane`, `--control`, `--ab A,B,SPLIT`,
  `--tone` (per-pane `linear|lutalpha|boost|raw|colormap[:viridis|turbo|diverging]`;
  `linearclip`/`clip` are accepted as deprecated aliases for `linear`), `--clip`
  (per-pane Linear clip: `off` or the per-tail percentile, e.g. `0.01,off,0.5`; omitted
  at each pane's depth default), `--share-clip` (per-pane `1`/`0` — lock the pane's bounds
  to the Control media's), `--curve` (per-pane tone curve: `auto` or a manual curve's
  points `VALUE:LEVEL/VALUE:LEVEL/...`, emitted only when some pane is manual),
  `--detail` (per-pane `1`/`0`),
  `--show` (per-pane visibility), `--scale` (per-pane Scale to the Control's size), `--tsync` (per-pane Visualization-sync),
  `--gsync` (per-pane Geometry-sync — rotation), `--rotate` (per-pane display rotation
  in degrees, `-180..180`), `--dai-rotate` (per-pane 1/0, add the DAI camera rotation —
  §9.1), `--dai [N=]PATH` (read pane N's — or, without `N=`, every media's — DAI from
  PATH; repeatable, §9.1), `--loop LO,HI`, `--op-params N=OP:KEY=v/v,KEY=v` (repeatable: pane `N`'s operator
parameters that differ from the library default, `OP` = `lut_alpha` / `boost` / `details`;
or, from a named preset, `N=OP[PRESET]` alone or `N=OP[PRESET]:KEY=v` with only the
parameters changed from it — `op_params::Spec`, `CimApp::op_preset_base`; the library
default stays unnamed, and a user preset named like a library one is written unnamed;
replay takes the library's preset of that name, else the user's, else warns and applies
the parameters over the default; §7),
`--name N=TEXT` (repeatable: pane `N`'s
  user-given name — keyed by index, not a positional list, since a name may hold commas),
  `--dai-column NAME` (repeatable: the DAI window's pinned columns, in lane order; the
  preview is not emitted) + `--dai-filter K=SPEC` (repeatable, `K` indexing those:
  `inside|outside:LO:HI`, `value:TEXT` per value kept, `text:TEXT` — `cli::DaiCond`;
  emitted only while the filter is on, and replaying one switches it on),
  `--stats-region X,Y,W,H` + `--region-tone 1|0`, `--dock SPEC` (repeatable, `cli::DockSpec`:
  `SIDE=THICK:WIN[/WEIGHT],…` for a side's windows in order, or `view=AT:WIN` for a cell of the
  view; replayed by `apply_docks`, which replaces the config's docks and opens the windows;
  emitted by `view_command` only — not the export command, whose `--canvas` is already the
  panes' area — and never for the View command window itself). Generated by the in-app "View cmd" window (`view_command`; `Action::ToggleViewCmd`, default Ctrl+E), applied
  after startup files load (`apply_view_state`). A command longer than `VIEWCMD_SHOW_MAX`
  (8191 characters, cmd.exe's line limit) is not shown — the window warns with its length
  instead — but still copies. The window's **Copy to clipboard**
  button and a global **Ctrl+Shift+C** shortcut both route through `copy_view_command`
  (egui's `ctx.copy_text`, so it goes via eframe's clipboard backend on every platform).
  While the timeline is past frame 0 the window offers two rewrites of **the command
  only** (the view keeps its frame; `ViewCmdOpts`, dropped when the window closes):
  **Start at 0** leaves `--frame` out, and **Add offsets** writes each multi-page TIFF
  (`Source::File` + `TiffSeq`) as an offset token pinned to the page it shows —
  `FILE,PAGE@OFFSET`, or with Start at 0 `FILE@OFFSET`, making that page its frame 0
  (the loop window then shifts back with it). The IFD offset is found by a header walk
  (`media::page_offset`) on `Workers::page_offsets`, off the UI thread; a pane pins
  once its offset lands (`drive_viewcmd_offsets` → `viewcmd_start` → `CmdStart`).
  Only present flags override defaults,
  and `view_command` **omits any flag left at its default** to keep the line short; a
  restored `--zoom`/`--center` clears `needs_fit`. Only the *shared* view is captured.
  The per-pane **on/off** flags (`--share-clip --global-stats --invert --detail
  --show --scale --dai-rotate`) are one table: `cli::PANE_FLAGS` names them (parsed alike
  into `ViewState::pane_flags`), and `app::lifecycle::PANE_FLAGS` gives each its getter,
  setter, sync group and default (emitted only when some pane differs from it). Apply and
  emit both walk it, and a Visualization row forces `--tsync`, so a new flag is a name and a
  row (`every_pane_flag_has_a_meaning`, `pane_flags_round_trip_through_the_view_command`).
- Positional args accept a **compact numbered-sequence token**
  `PREFIX%0Xu SUFFIX,START,END` (e.g. `sequences_%05u.tif,4,15`), expanded at
  launch. **Without its end** (`frame_%05u.tif,4`, or `…,4,`) the run goes on to the
  last file that exists (from `START` up to the first missing one — `open_ended`; just
  `START` when that is missing, so the open reports it), and a reload re-expands it
  (`folder_files`), so files written since join the timeline. A bare path → `Single`; a token
  ≥2 files → `Sequence` opening as **one** pane (`.tif` run → `ConcatSeq`, else
  `FileSeq`). `token` is kept on the pane's `Source` so reload/round-trip work.
  Drag-and-drop / the file dialog only produce `Single`s.
- A positional **offset token** opens a multi-page TIFF at a known IFD byte offset
  (§4, `TiffEntry`) → `Input::Entry` → `Source::File(path, entry)`:
  `FILE,PAGE@OFFSET` lands on page `PAGE` read straight from `OFFSET`;
  `FILE@OFFSET` makes the page at `OFFSET` frame 0. `OFFSET` is decimal or `0x`-hex.
  Parsed only when the arg isn't an existing path (`parse_offset_token`), and
  `view_command` writes it back (`cli::offset_token`). Both forms survive PowerShell
  unquoted (a comma-separated arg joins back into one string for a native command);
  `,@…` would not — PowerShell reads it as splatting — hence no comma in the
  page-less form.
- A positional **`compute:<kind>:<srcs>`** token (kind = `mean|std|add|sub|div|surface|fft`;
  `srcs` = one pane index for the reductions and Surface or `A,B` for the binary ops;
  Surface takes an optional `:<opts>` tail, §9) →
  `Input::Compute`, recreating a **Compute pane** from a
  view command (`view_command` emits it for a `Source::Computed` pane; §9). Normally
  generated for you, not typed by hand.
- **Videos** (`VIDEO_EXTS = [mp4,avi]`) always open **one pane each** — a video
  already is a timeline, so it is never grouped: a directory arg opens its
  images as one concatenated sequence **plus** one `Single` per video
  (`dir_inputs`, shared with drops/dialog via `inputs_for_path`), and a numbered
  `%0Xu` token naming videos expands to one pane per file rather than a
  `FileSeq`.
- A positional **list file** (`.txt`/`.lst`, `LIST_EXTS`) — or **`-`**, a list piped on
  stdin (read once, `stdin_list`) — names one entry per line: a file, a numbered token
  or a folder (its images, alphabetical). The lines are concatenated **in the list's
  order** into one pane exactly as a folder is (`list_files` → `group_inputs`, shared
  with `dir_inputs`; videos split off one pane each), the list's path (or `-`) being the
  pane's token. Relative lines are taken from the list's folder (the working directory
  for stdin); blanks, `#` comments and surrounding quotes are skipped; text is decoded
  with `dai::decode_text` (UTF-16 Windows saves). A file of a kind cim can't open is
  skipped (`ls | cim -` lists `notes.md` beside the images — and kept, it became frame 0
  and decided the sequence's type); a line naming nothing is kept, so its frame reports
  the error. Drops (`inputs_for_path`) and completion handle lists too.
  The view command writes the token back, so a stdin pane replays with the same pipe.
- **Symbolic links** are followed everywhere a folder is listed (open, reload,
  completion). A link whose own name has no extension cim knows takes its target's
  (`Format::of` → `read_link`/`canonicalize`, only on that fallback), and raster stills are
  decoded by **content sniffing** (`ImageReader::with_guessed_format`), so an
  extension-less link to a PNG decodes. A folder or list naming nothing loadable fails with
  `error.nothing_to_open` (`cli::names_nothing`) instead of being decoded as an image.
- A leading **`~`** is expanded by cim itself (`expand_tilde`: positional args, list-file
  lines, and the completer's read root — whose candidates keep the `~` for the shell to
  expand), since PowerShell, quoted args and list files don't. `~user` is not.
- `cli::folder_files(token)` re-lists a **folder** token's image files for a reload — and
  re-reads a **list file** the same way (stdin can't be re-read, so it keeps its files)
  (§9), sharing `list_dir_files` with `dir_inputs` so the order matches the open's.
- `--complete <word>` lists loadable completions (collapses numbered runs into the
  token — videos are listed literally, never collapsed); `--complete-dai <word>` does the
  same for `--dai`'s argument over DAI files (`dai::is_dai_file`), keeping a leading `N=`
  — both completers route to it when the previous word is `--dai` (bash also when
  readline split `N=PATH` at the `=`); `--completions
  <bash|powershell>` prints a completer. A folder candidate ends with **one**
  `MAIN_SEPARATOR`, and the bash completer sets `compopt -o filenames -o noquote` — the
  two are a pair. `filenames` is what makes the list readable (readline then shows only
  each candidate's **last component**, not the whole path we emit for substitution);
  `noquote` stops it *quoting* those candidates on insertion, which escaped the
  separator a folder ends with and put `imgs\\` on the command line. Spaces are then
  escaped by the completer itself on the way out and un-escaped on the way in (the word
  being completed carries them from a previous Tab), and the manual `nospace` for a lone
  folder candidate lets it be descended. `filenames` also marks each folder with a `/`
  when the candidates are **listed**, so with more than one the completer drops their own
  trailing `/` (a lone one keeps it: it is inserted, not listed) — else Linux listed
  `aaa//`. A **partly typed numbered token** (`seq_%05u.tif,` — what a Tab leaves when a
  run has several ranges) still completes: files are picked by the word's part before the
  `%` and the tokens they group into by the whole word; bash then lists only the part left
  to type (`1,10  20,30`), which is safe because nothing more is common to them, so
  readline keeps the word (PowerShell's list text likewise). `LOADABLE_EXTS =
  [tif,tiff,png,jpg,jpeg,bmp,webp,jp2,j2k,j2c,jpc]` + `VIDEO_EXTS` is shared by the dialog and
  the filter.

---

## 12. Settings & persistence (`settings.rs`)

`Config { language, background, max_columns, header_parents, ui_scale, cache_budget_mb, cpu_budget, jp2_max_mp,
cursor_dot, cursor_square_filled, cursor_square_size, timeline_preview, adaptive_render, cpp_lib_dir, gpu_operators, hardware_accel, export, rail_pinned, step, windows, docks, profiles, default_profile, keybindings }`
(`profiles` / `default_profile` = the saved profiles and the one a media opens with, §12.3)
(`step` = the frame bar's Step value, written when it is edited and read back as the
next run's `Playback::fast_forward` — the toggle itself starts off)
(`windows` = where each tool window was left and its outer size, keyed by
`PanelKind::key` — a key that is in saved configs, so never renamed — or `os:<title>` for
an OS window: §18)
(`background` = the panes' backdrop, sRGB, default gray 24 — `CimApp::pane_bg`, read by every layout, the lens and the docked panels' cells)
(`gpu_operators` = run each operator's GPU build when one is loaded, default on — §7)
(`export` = the export panel's lasting settings, §10 — every field `serde(default)`s on its
own, colours as premultiplied `[r, g, b, a]`) (`header_parents` = how many
parent folders prefixed to a pane's name — `CimApp::pane_name`, from
the pane's `Source` file / first sequence file, bare name for a Compute pane; default `0`)
(`jp2_max_mp` = the most
megapixels to decode from one JPEG 2000 image, default 32, `0` = whole — §3; live, and
the Settings row names the level the open panes landed on) (`hardware_accel` = build display pixels on
the GPU — §7.1 — **off by default**, and the checkbox is shown only under `CIM_GPU=1`
(§7.2); read **once at startup** since it also picks eframe's renderer, so Settings shows a
"restart to apply" note. An old config's `render_backend`
— the retired `Auto | Cpu | Gpu` dropdown — is an unknown field and ignored, so an
instance that had it on `Auto` comes back on the CPU) (`language` = the UI locale, §12.1; `cpp_lib_dir` = the folder holding the proprietary
operator libraries, loaded at startup and auto-loaded when the folder changes
— §7 — with a Browse/paste field plus found/not-found and loaded indicators in
Settings; empty = the `LIBS` folder next to the cim executable, else by name via `LD_LIBRARY_PATH`. `cpu_budget` = total
worker threads across the decode and rayon pools, 4–64, default 16 — §5.1),
saved as JSON via `ProjectDirs("dev","cim","cim")` — Windows
`%APPDATA%\cim\cim\config\config.json`, Linux `~/.config/cim/cim.json` (the user's
operator presets sit beside it in `op_presets.json`, written as soon as one is saved,
renamed or deleted — §7). Loaded on
start; **written automatically** once an edit settles — there is no Save button.
The window groups them: **Interface** (language, background, UI scale — a typed factor or percentage applied on Enter / focus loss only (`parse_ui_scale`), since rescaling on each keystroke moved the field under the cursor — parent folders
in the title, cursor square + filled, timeline preview), **Performance** (adaptive rendering, frame
cache, CPU threads, JPEG 2000 detail, and the shelved hardware toggle), then the C++
operators. The **keyboard shortcuts** are a side panel of Settings
(`PanelKind::Shortcuts`, `draw_shortcuts_window`): docked beside it like the export
preview — margin-free frame, header strip with a close cross, following Settings —
opened by the **Keyboard shortcuts** toggle at the end of Settings' Interface group (`CimApp::settings_side`:
it and the Profiles panel, §12.3, are the two side panels of Settings, one at a time), and
movable into the view like any side panel; its footer holds
**Reset shortcuts**. The actions are listed in three groups (`Action::group` →
`ActionGroup`: **Interface** — views, windows, chrome; **Control** — media, frames,
playback, zoom, reloads; **Tools** — the tool windows, overlay, lens), each row with
Rebind, Clear and **Reset** (`Keybindings::reset`: back to its default chord, taken from
any action holding it, or unbound when it has none; greyed while already at it).
Rebinding waits for a key that isn't a modifier: egui reports Ctrl / Shift / Alt / Super
as keys of their own (`Key::ControlLeft` …), so the first key event used to bind the
modifier itself (`is_modifier_key`). Its width is what the list took last frame (temp data under the
panel's id), since the action names and chords set it per language: a fixed width let the
list overflow it and left the header's move button short of the panel's edge. `adaptive_render` defaults to `true` (serde
`default_true` too), but a config file that already saved `false` keeps it.
`config` is edited live by the widgets, so `CimApp::autosave_config` (run each `update`)
notices a change by comparing against `seen_config`, arms `autosave_at` for
`CONFIG_AUTOSAVE_DEBOUNCE` (0.5 s), and writes on expiry only if `config != saved_config`
(the on-disk copy) — the debounce is what keeps a slider drag from rewriting the JSON every
frame, and the comparisons need `PartialEq`. It requests a repaint at the deadline so an
otherwise-idle app still writes. The grid's **max columns** (`max_columns`, 1–8) is not
in Settings but on the toolbar — the **Cols** slider between the zoom field and Media, in
a section of its own. **Reset shortcuts** (`Keybindings::default()` — the keybindings alone; every other
setting is left as is) is then saved the same way.

### 12.3 Profiles (`profiles.rs`, `app/profiles.rs`, `app/panels/profiles.rs`)

A profile is a named set of **Visualization** settings that a shortcut applies to the
selected media. It stores only what differs from **Basic** — what a media opens with:
Linear, the clip on above 8 bits (`app::profiles::basic_visual`, which `add_pane` starts
from) — as `profiles::Changes`: tone, palette, clip on/off and percentile, Share clip,
global statistics, a manual curve's points, Invert, bits off, Details, and operator
parameters by key (like the user presets). So a profile that leaves the clip alone gives
an 8-bit and a 16-bit media each its own. The **overlay** is left out: it names another
open media. Slot 0 is the built-in **Basic** (no change, never stored, can't be renamed or
deleted); slot `k` is `Config::profiles[k - 1]`, at most `profiles::MAX` (9) in all.

- **Applying** (`apply_profile`): Basic of the selected pane with the changes made, the
  overlay kept, written through `visual_mut` — so every synced pane follows, as with a
  Transformations edit. `Action::ApplyProfile(k)` (default Ctrl+Shift+`k+1`; Shift gives
  the digits on AZERTY), `NextProfile` / `PrevProfile` (unbound) from the last applied.
  The Shortcuts panel lists a slot only while a profile holds it, named.
- **Default** (`Config::default_profile`, 0 = Basic): every media opens with it
  (`opening_visual`, in `add_pane`), except in a windowless `--export`, which opens at
  Basic so its command replays exactly. A view command's own flags still override it.
- **The panel** (`PanelKind::Profiles`, beside Settings, opened by the **Manager** toggle at the
  right end of the Profiles section's Default row):
  the list (Basic first) and **New profile** (the selected media's changes, named
  `Profile N`, name field focused); for the picked one its name, a **Default** toggle, its
  shortcut (Rebind / Clear, the shortcuts' own rebinding), the changes from Basic, **Update
  from selected** and delete. Deleting moves the later profiles up a slot, and so onto its
  shortcut. Settings' section shows the default in a dropdown; the Manager toggle sits at its
  row's right end by last frame's widths (`settings_width_id`), since a right-to-left layout
  would widen the auto-sized window for good.

### 12.2 Proprietary names (`proprietary.rs`, `proprietary.yaml`)

Names that must not be in the repository — the DAI rotation columns / keys and each
operator's display **name**, **library** file and C **symbol** prefix (and LUT_ALPHA's and Details'
optional **`gpu_library`**) — come from a
**`proprietary.yaml`** that git ignores; `proprietary.example.yaml` documents the format
(with placeholders) and is parsed by a test. The first found wins:

1. a file **beside the executable**, else in the working directory (like `help.md`) — to
   change names without a rebuild;
2. the one **embedded at build**: `build.rs` copies the crate root's `proprietary.yaml`
   (or `$CIM_PROPRIETARY`) to `OUT_DIR`, `include_str!`ed — so a build made with it is a
   single file to ship. A build without it embeds an empty text: the generic build.

The names are then in the binary (as any literal is) — out of the *source*, not hidden.
Read once in `main` (`proprietary::init`, before the CLI, the libraries and the first DAI
lookup); a file that fails to parse gives a status note and the placeholders. Every entry
is optional: an operator falls back to its placeholder (`imageproc::OPS`; the Details
toggle keeps its `RC` label unless named), the rotation to *none*. Tests never see the real
names: `proprietary::get` returns stand-ins under `cfg(test)`.

### 12.1 Localisation (`locales/*.yml`, `rust-i18n`)

**Every user-visible string is a translation key** — nothing user-facing is a literal in
the source. Two locales ship: **English (the default)** and French. The tables live in
`locales/en.yml` / `locales/fr.yml` in rust-i18n's **version 1** format (one *flat* file
per locale, `_version: 1` then `area.key: text`), baked into the binary by
`rust_i18n::i18n!("locales", fallback = "fr")` in `main.rs`.

- **Reaching it:** `t!("area.key")` (→ `Cow<'static, str>`, which egui's `WidgetText`
  takes directly, so `ui.label(t!(…))` needs no conversion); `t!("k", name = v)` fills a
  `%{name}` placeholder. `app/mod.rs` does `use rust_i18n::t;`, so every `app` submodule
  gets it through its `use super::*`.
- **Dynamic keys** are used where an enum already has a stable id: `Action::label` →
  `action.<id>` and `Reduce::label` → `compute.reduce_<token>`, so adding an action or a
  reduction needs no second table — just a locale entry. The *ids and tokens themselves
  are never translated*: they key the config JSON and round-trip through view commands.
- **`fallback = "fr"`** means a key missing from `en.yml` shows French, not the raw key
  — which is silent, hence the tests (§16) that the two files carry identical key sets
  and that every literal `t!` key in the source exists. `en.yml` is still the *reference*
  table (new keys land there first); the fallback only decides what a gap degrades to.
- **Scope:** the toolbar/panels/manager/export/settings/modals, pane chrome, status
  notes, error and warning messages (including the ffmpeg/TIFF ones that surface as a
  pane error), **and the CLI `--help` page** (`cli.help`, one multi-line entry per
  locale). `main` therefore calls `settings::apply_locale` *before* `cli::parse`, since
  `--help` never reaches the window. **`help.md` is deliberately excluded** — it stays an
  external document the deployment owns (§12, below).
- **Changing language** (Settings → Language, listing each language in its own name)
  calls `apply_locale` immediately, so the UI is translated on the next frame — no
  restart. The choice is `config.language`, persisted by the ordinary autosave.
- **Not translated on purpose:** proper names (LUT_ALPHA, Boost, Details, Turbo, Viridis, MP4,
  fps), the A/B slot letters, and anything that is an identifier rather than prose.
- **Tool windows open from the top** (`util::window_pos`): placed by their top-left
  corner, horizontally centred, a little below the toolbar. A centre pivot kept the window's
  *centre* fixed, so any change in content height moved its top edge (the Transformations
  panel jumped whenever a group opened or a tone's options changed). Modals stay
  centre-anchored.
- **Text-sized chrome:** the pane header buttons are hand-painted at a measured width, so
  `draw_header` measures each *translated* label (`text_w`) instead of assuming the
  English one — a longer French word would otherwise clip.

**Help window** (`app/help.rs`, toolbar **Help** button, no keybinding). Renders an
**external `help.md`** (in the UI's language: `help.<lang>.md`, so `help.fr.md` in French, falling back to `help.md`; re-read when the language changes; keep both files in step) — looked for beside the executable first (how a release is laid
out, mirroring `LIBS`), then in the working directory; read on the **first open** (so an
unused button costs no I/O) and re-read by the window's **Reload** button, cached in
`CimApp.help_doc` as `Result<String, String>` (the error names every path tried). Only a
deliberate Markdown subset is rendered — `#`/`##`/`###`, `-`/`*` bullets (one nesting
level), fenced code, `---`, `| a | b |` tables (header row bold, the `|---|` row skipped, striped `egui::Grid`), and inline `**bold**` / `*italic*` / `` `code` `` — each line's
inline spans laid out as **one `LayoutJob`** so mixed styles wrap as a paragraph; anything
else shows as plain text rather than being dropped. It is a compact quick reference: the
default keys and the mouse/modifier commands in tables, then only the behaviour that isn't
obvious (docking, the separate DAI / Probe windows, the probe kinds); keep it that terse.
New `bool`/scalar fields take a `#[serde(default = …)]` so an older saved config still
loads.

`Action` = all bindable actions (view toggles, next/prev media & frame, fit/actual/
zoom, load all, open, toggle panels, **open Compute pane** (default `C`), play/pause,
**reload focused / reload all / hide media**, `SelectMedia(0..8)`). Buttons that
replicate an action carry its current shortcut in their hover tooltip
(`CimApp::hover_for` — `"Ctrl+R. <desc>"`, or just the chord when the button had no
description); it reads the live binding, so a rebind updates the tooltip immediately.
`Keybindings` is a `BTreeMap<action_id, chord_string>` with unique bindings, where a
**`Chord`** is a key **plus optional Ctrl/Shift/Alt modifiers** (`ctrl` = egui's
cross-platform `command`). It serialises as a `Ctrl+Shift+Key` string, so an older
config storing a bare key name still parses (a no-modifier chord). Matching is
**exact** (`Chord::pressed` — key **and** modifier set), so `R` (reload focused) and
`Ctrl+R` (reload all) stay distinct; rebinding captures the key press together with
the modifiers held at that moment (`Chord::from_modifiers`; since egui 0.38 a bare modifier
is a Key event of its own, which the capture skips — §12). The input may also be a **spare mouse button** (`Trigger::Mouse`:
`MiddleClick`, `Mouse4`, `Mouse5` — never the primary/secondary buttons, which pan and
draw), matched on its press events and captured the same way when rebinding; a mouse
chord never yields to a text field. Default `Reload focused = R`, `Reload all = Ctrl+R`, `Hide = T`, `Settings = X`; media
1–5 on the (AZERTY) digit row, the magnifying glass on `Ctrl+T`, Actual size on `Ctrl+S`, 6–8 unbound (the 6 key is `-`, Zoom out), Fit unbound.
The defaults skip `set`'s uniqueness, so `default_bindings_are_unique` guards them.
The pane header also has a **Reload** button (left of Hide). New default bindings do
**not** retroactively apply to a saved config (shows `—` until rebound).
While a text field has focus (`ctx.text_edit_focused()` — a focused button or
slider doesn't count), `handle_input` holds back the chords that type or edit text
(`Chord::yields_to_text_edit`: bare / Shift keys, Space, arrows, Home/End, Ctrl+A/C/V/X/Z/Y),
so typing doesn't trigger views while other Ctrl/Alt shortcuts stay live. **Tab**
(default `ToggleView`) would otherwise be stolen by egui's built-in focus navigation,
which lands on the first toolbar button; `handle_input` absorbs that focus move onto
a throwaway id each frame so Tab cleanly cycles the view and no button ever holds focus.

---

## 13. The update loop (`app/mod.rs::update`)

Each frame: apply `ui_scale`; `clock += 1` (on the **first** frame send
`ViewportCommand::Maximized(true)` — the window is **not** created maximized:
on Windows winit applies `with_maximized` at creation via `ShowWindow(SW_MAXIMIZE)`,
flashing the still-unpainted window **white** before eframe's own
hidden-until-first-frame logic can help, and Linux/Wayland often ignores the builder
flag anyway. Instead `main.rs` asks for an oversized window (eframe clamps it to the
monitor) and this command — processed after the first frame is painted — maximizes
it. On Windows the window is additionally **DWM-cloaked** in `new`
(`platform::set_cloak`) because eframe *shows* the window just **before** the first
`swap_buffers` presents it — a race the DWM intermittently loses, compositing the
still-blank window white for a few frames. A cloaked window is fully managed but
never composited, so nothing can flash; `tick` **uncloaks on the third frame**, once
a real maximized frame has been swapped, requesting repaints until then so those
first frames come even while idle); **resize both shared pools if `cpu_budget`
changed** (§5.1); `poll_opening` (add finished background opens) → `pump_decoder` →
`pump_render` (stage
finished tone renders) → `pump_dai` → `refresh_dai_filter` → `handle_input` → `advance_playback` → `drive_seek`;
`drive_eager` → `ensure_lookahead` → `prefetch_playback` (pre-decode upcoming frames while
playing, §5) → `poll_decoding_all` → `enforce_cache_budget`; clamp
`shared_frame` (and any stale `playback.prefetch`); `poll_watches` (reload any watched
pane whose source file changed and settled) then recompute any Compute pane (a deferred
`pending_recompute` button click, then `refresh_auto_compute`) — all **before**
`refresh_textures`, so a reloaded/recomputed texture (nulled by the reload/recompute)
re-renders and commits in the same lock-step group as the other panes, never drawn black
between the two; `refresh_textures`
(stage on-screen panes and, when all ready, flip them + commit a playback step, then render
the upcoming frames ahead, §7.4 — runs last so it sees settled frame/tone state, just before
drawing reads the textures); expire
the transient `status` note and `autosave_config` (write a settled Settings edit, §12);
draw the central panel (always the **whole window** —
the toolbar and bottom frame bar are anchored `Area` **overlays** floating over its
top/bottom edges, not layout panels, so hiding them via `Action::ToggleChrome` never
reflows the images; the frame bar shows whenever **any** media is a sequence), the
compute draft, windows (manager/export/settings/view-command/help), error popup, the
**">8 sequences" resource warning** (`pending_open` — Open anyway → `commit_open`,
Quit → close); apply deferred actions; `export_tick`; then a **paced repaint**.

**Transient notifications (`status`).** A single line shown **top-right in the toolbar**
at normal size (e.g. "Settings saved", "View command copied"). `update` shadows the
last value (`status_shadow`) to detect a fresh message, stamps `status_at`, and clears
it after `STATUS_TTL` (10 s) — so every `self.status = …` site, current and future,
auto-expires for free (and a `request_repaint_after` wakes an idle app to clear it).
Per-media errors are **not** this: they stay centred in their pane (`draw_pane_error`),
as does the modal `error_popup`. (There is no per-pane decode spinner — a pane holds its
last committed frame while the next one decodes / renders; see §7.)

**Paced repaint** (not `request_repaint()` at monitor rate — pure waste over VNC):
playback wakes when the **next frame is due** — `request_repaint_after(step −
playback.accum)`, not a fixed `1/fps` interval, so a render-gated commit that already
consumed part of the interval doesn't push the next frame late (while a playback step is
**in flight** awaiting its gate it instead sets a slow `DECODE_POLL` fallback, since the
worker wakes it the instant the frame lands — below); a pending background decode, an
**in-flight tone render** (`Workers::busy`), **or a running export** (which encodes on
its own thread — we just poll progress) wakes every `DECODE_POLL` (~30 fps, enough to
pick up landed frames and commit them); a fully idle app requests no repaint at all.

**Worker wake-ups.** Both the decode pool (`decoder.rs`) and the tone-render pool
(`renderer.rs`) hold a cloned `egui::Context` and call `request_repaint()` the instant a
job finishes, so a landed frame / render is drained (and, during **render-gated
playback**, committed) immediately rather than on the next paced repaint. Without this the
gate waited up to a whole frame interval for the paced tick, so playback ran at a fraction
of the requested fps whenever a frame needed a decode or an off-thread render (moving the
mouse — which forces input-driven repaints — masked it by waking the loop constantly).

Deferred actions (`pending_remove`, `pending_reload(_all)`, `pending_compute_create`,
`error_popup`) avoid mutating panes mid-draw.

---

## 14. Invariants & gotchas

- **Pane `id` is stable** across reorder/close and keys decode results + persistent
  readers. Vec index is *not* — never key by it.
- `cache.len()` is the **known length**, not residency; eviction keeps length.
  `insert` only grows it at `idx == len` (contiguous discovery).
- **Protected frames:** each pane's `frame_disp(i)` is never evicted.
- `disp_size(i)` (not `media.size()`) must be used for drawing/readout, since pages
  can vary in resolution.
- Files are opened **read-only with shared access**; `forget(id)` on reload picks up
  new contents.
- Export decodes independently of the display cache; export length = the **known**
  timeline at build time (press the export panel's **Load frames**, or a frame-bar
  "Load all" / "Load offsets", first for a full export — offsets suffices, since export
  only needs the discovered length).
- **A texture side is bounded by the driver, not by us** (§7): `GL_MAX_TEXTURE_SIZE`, 16384
  on software GL. Every upload path (`stage`, `upload_tex`, `prepare_overlay`) must keep
  within `max_side(ctx)` — `egui_glow` `assert!`s, so an oversized image is a **process
  crash**, not a bad frame. The GPU path (§7.1) checks its own `max_texture_dimension_2d`
  and falls back to the CPU.
- **Never time anything with `i.stable_dt`.** egui only reports the real elapsed
  time when the previous frame requested an *immediate* repaint; on a frame woken
  by `request_repaint_after` — i.e. every paced wake in this app — it substitutes
  a fixed `predicted_dt` (1/60 s). Under paced repaints that under-credits time by
  the pacing ratio (playback at 25 fps was credited ~17 ms per ~40 ms wake and ran
  at a fraction of the set rate; any user input masked it by making dts real).
  Use `i.time` deltas (wall clock) instead — see `Playback.last_tick`.
- **Content sized from a window's `available_width` must fit it exactly.** Since egui
  0.35 a window can't be narrower than its content, so a row that overflows by a few
  px widens the window, which widens the row again: the window grows every frame and
  can't be resized (the histogram chips once did this, 8 px/frame, by leaving their
  1 px `Frame` stroke out of the width). Subtract `Frame::total_margin()` (margin **and**
  stroke). Guarded by `headless::the_transform_panel_does_not_grow`.
- Every `egui::Window` is built with `.fade_in(false).fade_out(false)`, and every
  floating `egui::Area` (LUT editor, export preview, op params, compute controls,
  toolbar/frame-bar overlays, tool rail, timeline preview) with `.fade_in(false)`: panels
  appear and vanish at once. Keep that on new ones. (The tool rail slides away, at the user's
  request, but appears at once and doesn't fade.)

---

## 15. Performance notes (VNC / no GPU)

Everything in this section is about making the tool fast **without** a graphics card, and
none of it is superseded by the optional GPU path (§7.1): that path is off by default on
any machine without a hardware adapter, is never used by a pane running the C++
operators, and hands work back to the CPU on any failure. A GPU is an addition here, not
a replacement — the CPU pipeline stays the one that must be fast.

Done: lazy length, persistent readers, bounded LRU cache, LUT render + memoized bounds
+ reused buffer, **cross-frame LUT reuse** (§7 — `ToneLut` per pane, so fixed-tone
playback doesn't rebuild the 64 Ki table each frame), **incremental LRU eviction** (§6 —
a recency-ordered set per `SeqCache`, no whole-cache scan/sort per over-budget tick),
per-pane histogram cache, **paced repaints** (§13, no busy-spin while
decoding/playing), **display-resolution staging** for minified panes (§7 — nearest-decimate
the synchronous render so a grid of sequences doesn't render/copy/upload full-res textures
the screen can't show; seamless across 1×), **playback decode prefetch** (§5 — overlap
decode with display so first-pass / multi-pane playback doesn't stall on decode latency,
now **fair-dispatched** across panes and **adaptive-depth** on measured decode latency),
**worker wake-ups + wall-clock playback pacing** (§13/§8 — the decode/render pools
`request_repaint` on completion, playback wakes when the next frame is actually due and
times itself on `i.time` deltas rather than the paced-repaint-poisoned `stable_dt`
(§14), so render-gated playback holds the requested fps instead of collapsing to a
fraction of it), **off-thread big plain-LUT renders** (§7 — `ASYNC_RENDER_PIXELS`, so a
playback step's tens-of-ms LUT render doesn't block an update and hitch a concurrent
pan), an **off-thread, rate-limited auto-reload watch** (§9 — the signature I/O used to
run inline on every repaint, so panning/zooming with Auto-reload on stalled the frame
60–140×/s), **parallel per-pixel work** (§7/§14 — the display render, the export
composite and the analytic scans all split across cores), and a **single CPU thread
budget** (§5.1 — one live-applied cap covering the decode *and* rayon pools, so an
instance on a shared host runs the thread count Settings shows rather than one per
core). For shared multi-user servers there's also a **">8 sequences" resource warning**
(§13) before opening a heavy number of sequences at once. Remaining candidates: minor
per-frame allocations (`Action::all()`, `grid_cells`); a per-instance cache-budget cap /
lower default for shared hosts; capping the software-GL (llvmpipe) rasterizer threads
per session (`LP_NUM_THREADS`), which is an env/deploy knob, not code; and passing
`-threads` to the export ffmpeg, whose x264 encoder still sizes itself to the machine
(a child process, so outside the budget above).

### Network mounts (shared NFS/SMB) — the read path

Sources normally live on a **shared** mount, where the picture inverts: a 4096²×u16 page
measured **~150 ms of file I/O against ~0.1 ms of CPU decode**. Everything above tunes the
0.1 ms side. Two constraints shape what's allowed on the other: the mount options are not
ours to change, and the link is shared, so the goal is **to stop wasting round trips, not to
grab bandwidth**.

What the measurements said (keep these — they overturned two plausible theories):

- A `dd` block-size sweep plateaus at **~210–280 MB/s regardless of request size**, and cim
  already achieved 213 MB/s. So the ceiling is the path (server / shared link), *not* cim's
  read shape, and **cold-path headroom is ~11%, not a multiple**. Widening concurrency was
  dropped for this reason: at ~89% of the single-stream ceiling it could only contest the
  remainder, and only by taking someone else's share.
- Kernel readahead was **already working** — cim at 512 KB reads beat cold `dd` at the same
  size (213 vs 140 MB/s) — so `posix_fadvise` was dropped too.
- **Warm page cache runs 1.1–2.6 GB/s, ~10× the cold read.** The real lever is therefore *not
  reading cold at all*, which is why the Settings cache slider now shows **how many frames the
  budget holds** (`cache_budget_frames`): at 32 MB/frame the 1.5 GiB default holds only ~48,
  so scrubbing silently evicts and re-reads.

Done, in that light: **strip-run coalescing** (§4 — `decode_strips` merges file-contiguous
strips into one read, ~68 reads/frame → 1; contiguous runs only, since bridging a gap spends
shared bandwidth on bytes we discard), **positional reads** (`read_at` uses
`read_exact_at`/`seek_read` — one syscall, no cursor, and `&File` rather than `&mut File`),
**parallel per-file offset scanning** (§4 — `SCAN_FANOUT`; safe to widen because these are
*header* reads, latency-bound, so they cost the server cheap metadata ops rather than a share
of the link), and an **auto-reload watch that backs off with file count** (§9 —
`watch_interval`; one `stat` per file meant a 500-file run aimed 2500 filesystem calls/s at a
shared server).

Not done, deliberately: **decimated reads** for minified panes would cut bandwidth hugely, but
`FrameData` is the native cache behind the value readout, histograms, stats and export (§14) —
decimating it breaks pixel accuracy, so it would need a *separate* proxy cache. **Latency-driven
auto-tuning** of thread counts is wrong here: it widens exactly when the mount is busiest.
Worth one email to whoever owns the mount, though: `rsize=65536` caps single-stream throughput
at `rsize/RTT`, and `rsize=1048576` + `nconnect=8` would be worth several times anything above.

**Profiling the pipeline (`debug.rs`).** Launch with **`CIM_DEBUG=1`** to enable a
per-stage timing profiler and a **Debug** toolbar button (both hidden otherwise, so
there's zero cost in a normal run — `debug::enabled()` reads the env var once and every
record site is gated on it). Each stage on the read→display path records into a bounded
ring buffer (last ~120 samples → last/avg/min/max): **Read (file I/O)** and **Decode
(CPU)** — split at a `TimedFile` shim under the persistent TIFF reader that accumulates
time spent inside `read`/`seek` calls (the `tiff` crate interleaves reads with
decompression, so the I/O layer is the only place the two can be told apart; carried back
per job on `Done.elapsed`/`Done.io`; an OS-page-cache hit reads as near-zero I/O, and a
standalone still can't split so it records wholly as Decode) —, **LUT / tone render** and **Operators**
(LUT_ALPHA/details, split and timed on the render worker via `RenderDone.lut_time/ops_time`,
plus the synchronous cheap-pane LUT timed in `stage`), **Texture upload** (handing the
image to egui — which only *queues* the copy), **Update** (the whole `update` CPU frame) and
**Paint** — the real cost of getting pixels to the screen: the previous frame's eframe CPU
time (`Frame::info().cpu_usage`, which stops before the swap that waits for the display)
minus its update, i.e. tessellation, the **texture uploads** and the draw, on the main thread
(egui_glow uploads synchronously from client memory: `glTexImage2D` for a `set`,
`glTexSubImage2D` for the partial updates cim writes into existing textures, §7). Paint is also split by whether its update uploaded anything
(`paint_upload` / `paint_idle`): if only the first swings, the uploads are the cost; if
both do, it is the draw or the driver — some drivers take the vsync wait inside a draw call
once their queue of pending frames is full, which then reads as paint, not as the swap.
Below the table, the texture data handed to egui per update (`Metrics::uploaded`, MiB) and
the frames waiting in the upload queue (§7.4). The `⏱ Debug` window (`draw_debug`)
tabulates them — last / avg / **std** / min / max over the recent samples, plus a lifetime
count — so the bottleneck stands out, and its **Reset** button clears every timing and the
playback counters to measure from a given moment. The window's text is **plain ASCII** (no
`…` / `·` / `—`): it is copied out to be reported, and a VNC clipboard mangles anything past
Latin-1.

---

## 16. Testing

Inline `#[cfg(test)]`, run against **synthetic fixtures generated at test time**
(`src/testutil.rs` — multi-page u16 TIFFs with varying page sizes, PNG runs, a
hand-written 1-bit bilevel-mask TIFF, plus the two checked-in `.jp2` fixtures of
§1); the ffmpeg-dependent tests (MP4 encode, `media::video` probe/decode/seek
against a generated `testsrc` clip) skip when `ffmpeg` is absent, while the
ffprobe-output parsing and the seek math test without it. `media::jp2` decodes
its fixtures **bit-exactly** against the closed-form values they were written
from — 16-bit grey staying 16-bit and RGB coming back through the reversible
colour transform, both encoded by an independent implementation, so the test
pins interoperability and not just self-consistency — plus `shape_for`'s colour
space mapping (grey+alpha → mono, RGB(+A), CMYK refused), the lossy-overshoot
clamp, garbage erroring instead of panicking, and every extension in `EXTS`
being present in `LOADABLE_EXTS`. Coverage: `cli` token expansion/grouping (incl. **video dir/token/completion
exclusion**); `media` lazy length / probe
discovery / eviction (incl. **LRU peek order + shown-frame protection**), **LUT render
matches the float reference** bit-for-bit, a manual curve renders through its points on
the table, small-output arithmetic, float and 16-bit paths alike, **Colormap maps through
the palette**,
mask/intensity renders, region stats + save round-trip; **offset-anchored jump** (lands
on a mixed-shape page bit-exact with the chain walk, nothing before it discovered; an
anchor survives an in-place rewrite and is refused by a reshaped file, which then walks);
**percentile equivalence**
(whole-image == full-frame region, integer and float, with golden values);
**parallel-scan equivalence** (percentile, histogram, stack reduction and binary combine
each give bit-identical results across 1/2/3/4/8-thread rayon pools, and a region scan
still ignores pixels outside it); `cpu` **budget split** (the two shared pools never
exceed the total at any budget, out-of-range values clamp, **nested** parallel work stays
within the cap — counting the distinct workers that actually ran, since
`current_num_threads` alone wouldn't catch a job escaping to the global pool — and a
resize mid-job can't deadlock; the resizing tests share a `SERIAL` mutex because the
pool is process-global);
`renderer` **worker output == plain LUT render** when no operator library is loaded;
`render` **the operators' 16-bit input is independent of the split** (whole image,
decimated, region and a serial-sized region against a naive per-pixel reference at
1/2/4/8 threads, into a reused buffer with stale longer contents) and **the expansion
keeps the top byte** on both sinks, above and below `PAR_MIN_PX`;
`thumbs` **a thumbnail is the decimated pane render** (the preview is a
decimation of `render_lut`, not a second tone path) and `step_for` bringing every size under
`THUMB_PX` without over-decimating; `app::decode` **prefetch interleave order** + **adaptive depth**, the **texture-limit clamp**
(`texture_fit_step` brings every size within the backend's limit across a spread of limits,
and never decimates one step more than needed — a `floor` instead of a `div_ceil` leaves the
texture a texel too wide, which is a crash, not a blemish); **out-of-order probe
results can't truncate a sequence** (a batch's misses delivered before the hits ahead of
them — the ordering a walk racing a probe can genuinely produce); `app::help` inline-span parsing (every character of a line survives, an
unterminated marker stays literal); **localisation** (§12.1 — `en.yml` and `fr.yml`
carry identical, duplicate-free key sets; every literal `t!` key in the source is
defined; every bindable `Action` has an `action.<id>` entry — the three gaps that
otherwise show up only as English text or a raw key at runtime); `palette` endpoints /
diverging-centre / token round-trip; `cli` **`--share-clip` / `--tone colormap`** parsing; **JPEG 2000 levels** (the chosen
level is the *finest* that fits the budget and always brings the image under it across a
spread of budgets and sizes, an image already under it is never reduced, `0` means whole,
a tiny budget stops at the thumbnail floor rather than reducing forever, a reduced image
says so in its name, and a re-level decodes **from the kept codestream** — changing the
frame's size and no-oping when the level is unchanged);
**DAI** (`dai` — a folder with images lacking a DAI file (still run and one-page-TIFF
concatenation), a hand-named file, yaml beyond the subset, csv header skipping / decimal comma / quoted `;` / padding, the yaml
subset, the preamble-proof csv header, UTF-16 / Latin-1 decoding, `proprietary.yaml`
parsing (and the committed example), column typing (0/1 stays int) and merging across files, fuzzy ranking, float
display, name affinity and csv-vs-yaml preference, the graph's range clamp, a TIFF's rows per page, a still run binding
per-file yamls or one run-wide csv, an unreadable match reported but not fatal; and
`dai_rotation_follows_the_exported_frame` — the export's per-frame rotation adds to the
pane's); `the_dai_filter_limits_playback_and_steps` (the passing frames only, over the
frontier and the wrap, conditions added up, off, none passing) and
`a_filtered_stride_lands_on_passing_frames_only`; **`export_command_replays_to_the_same_pixels`** (a chrome-shown session's export
command, replayed windowless under a different saved config, composes the same bytes —
both an uncropped grid with rotation/labels and a Local-LUT crop; mutation-checked
against a rounded zoom and a flipped LUT switch); `cli` export-flag parsing, label-anchor
tokens, `split_command` and `parse_command`; `view` `fit_within` (a fit clear of the
bars); `export` full compose→ffmpeg encode, **two-pane parallel (scoped-thread) compose**,
**pixel-exact region crop** (incl. rotated), **multi-row grid labels anchored inside
their own cell** (the output-fraction the panel's label preview scales by), **a Computed source recomputed per
exported frame** (the composed pixels equal the same `combine_frames` done by hand on
each page, and the values move frame to frame — the export/view parity rule of §10),
**full-frame export == live LUT render** (and the same at 256×128, past `PAR_MIN_PX`, so
the **row-parallel composite** is checked against it at several thread counts),
content-only export (`content_region`
excludes background) + still background crop, **a size-mismatched overlay skipped rather
than stretched** and **a pinned region driving the exported tone** (the two §10 mirrors
that had actually drifted — the export used to stretch the overlay the view refused to
draw, and carried no region at all). `tone` covers its own maths directly:
**`frame_bounds` == the `FrameData` call it stands for** across clip on/off × region
some/none on an integer and a float frame, a **region outside the frame falling back to
whole-frame bounds**, `stretch` ignoring LUT_ALPHA, and `synced_index` holding a short
media / pinning an unsynced one / not dividing by zero. The parity/equivalence tests are
the net that guards the unified `render_display` / `percentile_rect_*` / `tone::*`
paths (§7, §10).

The typed scans are held to their per-sample originals: `the_extent_scan_matches_a_naive_fold`
and `the_level_histogram_matches_the_per_sample_formula` (every sample type, alpha, NaN / ±∞,
both sides of the parallel split — `level_histogram` folds the typed slice pixel by pixel through
`fold_pixels`, an integer frame straight into one bin per value). The app-level ones: `a_scale_change_tears_down_what_the_old_frames_built` (the one
`frames_changed` teardown moves `render_gen`, which rejects renders and decodes in flight),
`a_binary_pane_fills_as_its_inputs_land` (the Add/Sub fill skips itself while nothing in memory
moved, and resumes when it does), `pane_flags_round_trip_through_the_view_command`,
`quoted_args_split_back_whole`, `default_bindings_are_unique`,
`bucketed_matching_picks_what_an_exhaustive_search_does` (DAI), and
`concat_sequence_concatenates_pages` (which also refuses a full layout shorter than
discovery).

The network-mount read path (§15) is guarded the same way — by equivalence, since every
change there is meant to alter *only* the shape of the I/O: **strip-run coalescing**
assembles the same bytes however a page's strips split into runs (contiguous, disjoint,
and both mixed orders, against a naive strip-by-strip reference), and a multi-strip page
still decodes bit-identically to the `tiff` crate; **parallel offset scanning** keeps
counts in file order across more files than one batch holds, and an unscannable file
does not cancel a `fast_jump` that lands before it (while one that needs it still fails);
`app::watch` covers the signing back-off (flat call rate, capped). All three were
mutation-checked — misaligning the chunk assignment, and failing the whole batch instead
of the prefix, each make the relevant test fail.

---

## 17. Conventions

- **Commits:** small, one concern; imperative summary + a short *why*. Committed
  directly to `main`.
- **Commit and push each feature as it lands.** When a request lists several features,
  commit each one separately (once it builds, is formatted and passes clippy/tests) and
  `git push` to `main` right away — no branches or PRs — unless the user says otherwise.
- **No AI attribution in commits.** Commit messages carry no `Co-Authored-By: Claude …`
  (or any other AI / `noreply@anthropic.com`) trailer, no session links, and commits are
  authored as the repository owner's own git identity — never as Claude. The same goes
  for PR descriptions ("Generated with …" lines) and anything else pushed.
- **Always `cargo fmt` before committing** — the whole tree is rustfmt-clean
  (default settings, no `rustfmt.toml`), so `cargo fmt --check` must pass on every
  commit. Formatting-only churn then never rides along with a real change.
- **`cargo clippy --all-targets` is expected to be silent.** Fix the warning where
  there's a real fix; where the lint is wrong for this code, `#[allow(…)]` it *with
  a comment saying why* (see the `large_enum_variant` allows).
- **Computations run off the UI (main) thread.** Anything that scales with the image
  or the frame count — a Compute result, a scan, a build, a decode — goes to a worker
  and lands back by pane id (the `crate::worker::KeyedWorker` pattern, §9 "Compute
  panes"); the UI thread only requests, installs and draws, and the last result stays
  up meanwhile. **When moving a computation off the UI thread could cause an issue**
  (a result showing an update or more late where the view relies on it being there
  synchronously — the lock-step commit, the export plan, a test's ordering — or a
  behaviour change the user would notice), **ask the user before doing it** rather
  than choosing silently.
- **Clean up the disk space you used** (agents), before ending the turn. Each test run leaves
  its fixtures (~150 MB) in `<temp>/cim_fixtures/<pid>` until a run over an hour later:
  delete the folders of your finished runs, and after each run when repeating the suite
  (100+ runs once filled the disk). Delete any build folder of your own (a separate
  `CARGO_TARGET_DIR`, a copy of the sources) once the work is done, and the
  `incremental/` folders your builds left in `target/`. Keep the rest of `target/` (the
  user's builds), and never touch what a running `cim` or `cargo` is using.
- **Build target:** Windows, debug, during development.
- **Style:** match surrounding code (comment density, naming, `pub(super)` methods,
  free helpers in `app/mod.rs`).
- **No user-facing string literals.** Any new label, tooltip, status note or error the
  user can read goes in `locales/en.yml` **and** `locales/fr.yml` and is reached through
  `t!` (§12.1); the tests fail on a key defined in only one of them. Comments and doc
  comments stay in English.
- **Video limitations (§3):** frames are 8-bit (higher-depth sources tone-mapped
  down by ffmpeg) and frame↔time assumes CFR — a VFR file may land ±1 frame on
  seeks.
- **JPEG 2000 (§3):** decoded in-process, at native depth, with no external tool — but
  it is an expensive codec, so a large image is decoded at a **reduced resolution
  level** (`Config::jp2_max_mp`) and the pane *is* that smaller image, named
  accordingly. This is the only place a displayed pixel is not a source sample
  (the wavelet's lowpass is an average), which is why it is stated in the media's
  name and switchable off. Opening still runs on the UI thread, so the budget is
  also what keeps an open from freezing it for half a minute.

## 18. UI design

Rules every panel, overlay and painted widget follows, so the app reads as one thing.

- **Reach for the shared pieces first.** A typed value is `util::commit_field` (select all on
  click, Enter or a click away commits, Escape abandons); a collapsible group with a clickable
  title is `util::group_header`; a painted icon button, `segmented`, `lin_log` and `caption` are
  in `app/widgets.rs`; a live reorder paints with `reorder::paint_open_slot` /
  `paint_held_outline`; a per-pane floating `Area` takes its id from `canvas::PaneArea` (a HUD:
  `canvas::pane_hud`); a fuzzy list is `dai::fuzzy_rank`; a pane's render tone is
  `CimApp::display_of`; an orientation is `view::Orient`; a statistic of a frame is a job on
  `Workers::stats` (`app/stats.rs`); a plot's x zoom is `plot_zoom::PlotZoom`; a side panel (one beside another panel) is
  `CimApp::show_side_panel` with its header from `CimApp::side_header`; a call to the
  system's windows goes in `app/platform/` (a window's place to keep, `Config::remember_window`).
- **Colours come from `app/theme.rs`.** A new panel, plot or widget takes its colours from
  there (a warning is `WARN`, a caption `MUTED`, a plot `PLOT_BG` / `PLOT_GRID`, a tooltip
  `TIP_*`) instead of restating an RGB literal; a colour that means something new gets a
  named constant there.
- **Square corners everywhere.** No rounded rectangles: windows, menus, popups and every
  widget state get `Rounding::ZERO` from the global style (`CimApp::new`), and anything
  painted by hand — `Frame`s, `rect` / `rect_filled` / `rect_stroke`, tooltips, badges,
  chips, icon buttons — passes a rounding of `0.0` (or leaves a `Frame`'s default, which is
  square). Don't add `.rounding(…)` with a non-zero value. Circles stay where a circle *is*
  the mark (curve handles, plot points, the A/B knob, the peak dot): the rule is about
  boxes, not dots.
- **One close button, one move button, no collapse.** Every panel that can be closed uses
  the app's painted cross, framed only while hovered (`widgets::close_button`), and has a
  painted **move** button beside it (`canvas::dock_button`) in place of egui's collapse. An
  `egui::Window` gets both through `ShowPanel::show_panel(ctx, &mut open, &mut dock, …)`
  (`app/dock.rs`) **instead of** `.open(&mut open).show(ctx, …)`, with
  `let mut dock = self.dock(PanelKind::…, title)` before and `self.apply_dock(dock)` after
  (the content borrows the app in between): the window is shown non-collapsible without
  egui's button, and the cross and the move button are drawn and hit-tested afterwards on
  the window's layer, where egui would put its button — title and dragging stay egui's. A
  side `Area` panel docked beside another (LUT editor, operator parameters, export preview)
  puts `close_button` (where it has one) and `dock_toggle_button` at the right end of its
  header row.
- **Side panels float free only beside a parent in the view.** The LUT editor, the
  operator parameters, the export preview and the keyboard shortcuts open beside their
  parent (`dock_beside`) and follow it. Beside a **floating** parent a side panel is part of
  that window: its `Area` isn't movable and a drag of it does nothing. While the parent is
  **in the view** (`side_may_float`: `side_parent` is docked), dragging the side panel by its
  background (`side_area` — a movable `Area` held at `current_pos` while attached) detaches
  it (`side_dragged` → `CimApp::side_free`), and it then stays where it was left, like a
  window (a detached operator panel no longer widens the LUT editor's anchor). Moving it
  into the view and back out re-attaches it, and so does its parent floating again (moved
  out of the view: `PanelKind::side_panels`). Per session.
- **The DAI and Probe windows are OS windows** (`app/native_window.rs`, `show_native_window`;
  each keeps a `NativeWindow` and forwards its move, `moved`, to `own_side_drag`), so it
  drags onto another monitor; no button, it opens that way. It **looks like every other
  window**: borderless, filled by the same `egui::Window` + `show_panel` (`fill_window`; the
  content must take all the room, `set_min_size`, or egui shrinks the window to it). A drag
  of an edge is handed to the system (`drive_grab`: `BeginResize`), only once the window has
  the focus — X11 would keep the pointer otherwise; a drag of its header (egui's widget, by
  egui's own id for it) the app moves itself (below), so Ctrl can dock it at any point of the
  move. Only where the window's place isn't known (Wayland) does the system move it
  (`StartDrag`). On Windows `square_frame` turns off the rounded
  corners, and the shadow with the pixel row egui's `with_undecorated_shadow` reserves for it.
  An *immediate* egui viewport: its content draws inside `CimApp::frame` with `&mut self`,
  so both windows always repaint together, each present waiting for its own monitor.
  Measured on a bare test app, main window at 165 Hz: the second window on a 60 Hz monitor
  holds the main one to 60 Hz on glow (not on wgpu); on a 144 Hz one, to 144 on both. (A
  deferred viewport has no such cap but can't borrow the app.)
  The app's window **owns** it (`set_owner`: a Win32 owner; on X11 `WM_TRANSIENT_FOR`, set by
  `app/platform/x11.rs` over its own connection, as winit has no call for it; nothing on Wayland):
  above a maximized app window, not above other applications, no taskbar button (so no
  minimize). Not while the UI-hidden overlay is up: raising an owned window may raise its
  owner too, over the overlay. Opened hidden (Windows: cloaked, uncloaked at `REVEAL_AT` once
  drawn; 40 switches sampled on screen: no white or black flash), without taking the focus
  (X11: `_NET_WM_USER_TIME` 0); it runs `handle_input`, so the shortcuts work there — which is why
  `draw_dai_panel` ANDs its result into `dai_panel.show` rather than overwriting it: the
  DAI shortcut pressed in its own window had just closed it. Reopened
  where it was left (`NativeWindow::place`), in later runs too (`Config::windows`,
  `os:<title>`). In the view, and wherever
  viewports are embedded (headless), it is the in-app panel. Checked on screen on Windows
  only: the X11 part compiles but has not been run.
  A test script that clicks by jumping the cursor must not land on the same pixel twice:
  winit drops a move to the last position, and egui then ignores the click.
- **Panels in the view (`app/dock.rs`).** The move button takes a panel out of its window
  into a cell of the view (`CimApp::docked`: each panel with its place among the view's
  items). The view's items are `Slot`s — the shown panes in a grid, else `Main` (the
  Single / A/B view, or a grid's hint) — with the open docked panels inserted at their
  places (`slot_order`), laid out as one grid (`layout_slots`); `grid_cells` returns the
  panes' cells, `main_area` / `single_area` the single view's (the export's Single/A/B
  layout and its `--canvas` use `single_area`, so a replay sees the same pane area). A
  newly moved panel goes last. Each panel is independent, the side panels too.
  **Dragging a panel** by its background — anywhere no widget is: its header, margins,
  around the content (an interact sensed first, so widgets win; the title label is not
  selectable) — moves it to another cell, like a pane's Ctrl-drag: `show_docked` leaves
  the start in temp memory, `drive_panel_drag` (top of `draw_central`) takes it up and on
  release moves the panel in the slot order (`remove` + `insert`; the open panels' places
  become their new indices). While held it follows the pointer (`panel_drag_preview`, the
  `pane_drag` maths over every slot) on the middle order, outlined; the panes glide to the
  slots the drop would give them (`draw_grid_panes` takes per-pane targets), and so does
  the single view's picture (`glide_main`), with their floating areas; the landing slot
  stays open and tinted. A pane's Ctrl-drag still moves panes among the panes' cells only.
  A docked panel draws on the background order (`show_docked`) so floating windows stay
  over it: a header (title, move-out, close) for a window, then its content centred in the
  rest of the cell by last frame's size (`centered`) inside a two-way `ScrollArea`. A
  closed panel gives its cell back (`panel_open`) and takes it again when reopened. The
  docked set is per session, not persisted. Known gap: a Grid export's `--canvas` replay
  has no panels, so its cells (and the content they show) differ from the view's while
  panels are docked.
- **Windows docked on the sides (`app/side_dock.rs`).** A floating window dragged by its
  title with **Ctrl** held can dock on a side of the view, outside the panes' grid
  (`CimApp::sided`: each window and its side, in order along it). `show_panel` sees the drag
  (egui's `__title_click` / `move` widgets of the window's area) and `apply_dock` starts a
  `SideDrag`; `lay_out_sides`, first in `draw_central`, follows it and on release docks it, and
  splits the view: `full_area` is the whole view, `last_area` what the docks leave the panes,
  so everything sized from `last_area` (grid, single view, cells of the panels in the view,
  export) works unchanged. `chrome_insets` measures against `full_area`, so a dock under the
  toolbar or frame bar keeps its content clear of them and the panes under a top dock don't.
  While held with Ctrl — **docking mode**, as VS Code docks its panels — the window is hidden
  (`Dock::hide`, `panel_hidden`; its side panels with it) and its title follows the cursor,
  centred a little under it (`paint_dock_label` on the tooltip layer, `panel_titles`; cut off by
  the screen's edge, never pushed inside it), so a window can't be stopped by the screen's border.
  egui's own move of it ends when it hides: from then on, with Ctrl released, the app draws it
  centred on the pointer, its title bar under it (`side_dock::title_grab`: the grab is reset as docking mode starts; `SideDrag::hidden`, `Dock::pin`), and a release with
  no slot floats it there. The view is laid out as if dropped (`side_docks`): the slot opens
  in a light, faded accent blue outlined in the accent (`DOCK_SLOT_FILL` / `DOCK_SLOT_BORDER`);
  the free edges are not drawn. **The layout eases** (`ease_rect`,
  cubic ease-out over `DOCK_EASE` = 0.15 s): the panes' area (`last_area`), the docked windows
  and the slot, so the panes make room smoothly; it snaps while the view itself is resized or a
  seam is dragged (`dock_snap`, `seam_held`). Near a free edge
  (`band`: a sixth of the view's width for the right side, of its height for top and bottom,
  from the panes' edge; the whole slot once shown there) docks on it; over a side with
  windows, before or after them by where along it (`side_target`). Left and right run the whole
  height, top and bottom between them; a side's windows divide it by their weights
  (`side_weight`, `side_dock::Weights`), and the seam between two of them (`split_seam`) shares
  what they had anew. A side a window opens takes half of what the panes had, and a window
  joining a side takes half of it — the others' weights together (`joining`; previewed by
  `side_preview` while held); put back on its own side it keeps its share. Then the side's seam
  with the panes (an `Area` on the middle order, over the docks) resizes it (`side_size`). A docked window draws
  through `show_docked`, so its header has the move (back to a window, `refloat`: where it floated
  before docking) and close buttons; a drag on its background **with Ctrl held** lifts it out under the pointer
  (`lift_side`: it takes `show_docked`'s drag start before `drive_panel_drag` does, but as egui
  starts that drag on the press, only notes it, `side_press`, and lifts once the pointer has moved
  `LIFT_AFTER` with Ctrl down — without Ctrl, clicks and drags are the content's, as the user
  asked; `Placed::ctrl_lift` shows the grab cursor only with Ctrl), in docking mode at once, to
  another side, or floating where dropped (Ctrl released, it shows as a window under the pointer). Never on the left (`Side::DOCKABLE`): the vertical panels (rail,
  windows opening beside it) keep it; a saved left dock is dropped on load. The tool rail sits at the panes' left edge. Where each window is
  docked (sides, their order, thickness and weights, and the grid cells) is kept across runs:
  `Config::docks` (`DockPlaces`, by panel and side keys), written by `keep_docks` each pass
  (not while a window is held) and read back by `restore_docks` at startup; which windows are
  open is not kept. The DAI and Probe windows, OS windows of their own, dock too: a header drag is
  not handed to the system (`drive_grab`) but moved by the app, Ctrl or not
  (`ViewportCommand::OuterPosition` under the pointer, which the held button keeps sending to that
  window; on X11 the pointer's screen place is asked of the server, `platform::pointer_on_screen`,
  since the window's place plus the pointer's in it ran ahead of the pointer; Ctrl also read from
  the system, `platform::ctrl_held`, as the keyboard may be the app window's), and reported (`NativeWindow::moved`, in the app window's points) to
  `own_side_drag`: the `SideDrag` then reads the pointer, button and Ctrl from it (`ext`), the app
  window seeing none of them. Docked, it is the in-app panel; it reopens as an OS window where it
  was before that move (`before_own`). In docking mode it can't be hidden — the drag's pointer
  events come to it — so it **becomes the label**: shrunk to it by commands, its least size
  lowered *before* its size and both asked again each pass until the window has them
  (`NativeWindow::label`, `label_size` — through the builder's diff the order wasn't kept, and a
  window manager taking the size first held it at the old least, 480 x 240, around a small label),
  painted with the title alone at its own size and held centred under the cursor by that size
  (`drive_grab`'s `label` grab); out of docking mode it takes back its size (`restore`, asked again
  for up to `RESTORE_TRIES` passes) centred on the pointer, its title bar under it (`title_grab`), and records no place meanwhile. Assumes both windows on monitors of the same scale. Pure parts guarded by `side_dock::tests`; checked on screen on Windows.
- **The tool rail (`app/rail.rs`).** A strip of painted icons on the left edge, for the
  tools and the windows that work on the media; the toolbar keeps the files, the view and the
  app's own windows (Media, Settings, Help). A new function gets its button here. Hidden, it
  leaves a tab on the edge; the pointer reaching the edge (`EDGE_W`) shows it **at once** (no
  wait, no slide), and it slides away (`SLIDE_SECS`) the moment the pointer has left it
  (`Rail::update`, pure, unit-tested) — both as the user asked. A held button never opens it, nor does an edge covered by a window. Its pin is
  `Config::rail_pinned`, **on by default** so the rail is seen. It floats over the images, centred on the window's height whether or not
  the frame bar is there (`headless::the_frame_bar_does_not_move_the_rail`), and hides with the rest of the chrome.
  Its first group is the **tool** (`Tool`: Pan, Zone, Line; per session) of a **left-drag** on
  an image. Zone and Line go through the right-drag gestures' own code (`region_input`,
  `line_input`), which read the pressed point from `tool_start` and then follow the button
  noted in `RegionSel` / `LineSel`; the right-drag gestures work with every tool. Ctrl / Alt
  drags, the A/B divider and a plain click (selects the pane) are unchanged. With Line the
  zone has no handles, and with either the export crop has none, so the drag draws over them
  (`region_handles`). While another tool than Pan is picked, the tab shows its icon on the
  accent and the cursor is a crosshair. Guarded by `headless::the_picked_tool_takes_the_left_drag`.
- **Windows reopen where they were left, across runs.** `show_panel` seeds a floating
  window's `default_pos` / `default_size` (outer size, egui ≥ 0.38) from
  `Config::windows`, which egui honours only on a window's first showing, and hands its
  rect back through `Dock::shown`; `apply_dock` writes it (whole points, so the autosave
  doesn't churn). A window that sizes itself (`Dock::auto_sized`: Export, Settings) keeps
  only its place. Not for a window drawn in an OS window of its own (`native_window`
  keeps that one's place itself), nor docked in the view.
- **The Media manager's list** (`panels/manager.rs`) asks for `MANAGER_ROWS` (10) media rows,
  measured from last frame's rows, as its scroll area's `min_scrolled_height`: the window
  (whose height follows its content) grows to them, a shorter list takes just its rows, and
  past ten it scrolls. A scroll area otherwise fits in the height the window already has, so
  a window that opened small (or at a small saved height) never grew. Its height is set by
  dragging the strip along the window's bottom edge (`manager_list_h`, for the session); a
  double-click there gives the automatic height back.
- **Windows fit their content, both ways.** A window that is a form (Export, Settings)
  is `Window::auto_sized()`: a row that appears widens it and it shrinks back when the
  row goes, and a side panel docked to it (`dock_beside`, from this frame's rect) moves
  with its edge. `resizable(true)` — or plain `resizable(false)` — never does: egui keeps
  the largest width the window had and spans the title bar over it. The available width
  of an auto-sized window is unbounded, so nothing in it may fill it: `util::fit_separator`
  instead of `ui.separator()`, fixed `desired_width`s on text fields and progress bars, and
  `set_max_width` around a label that must wrap (`the_export_window_fits_its_content`).
  Windows whose size is the user's choice (plots, tables, long text) stay resizable.
- **The toggle button** (`app/toggle.rs`): Loop, Step, Reverse, the Transformations panel's
  Flip, the Media manager's Scale and Control, the DAI panel's Follow, its Filter (also in the frame bar), the View command
  window's two options. Dim blue with an
  accent outline while off, the full accent while on, so it stands out from the grey
  buttons beside it that do something once (Play, Load all). `toggle(ui, &mut on, label)`
  switches a `bool`; `Toggle` is the widget alone (a click that does something else,
  `add_enabled`). Only those: the toolbar's window buttons, Auto-reload, Surface's options
  and `⚙` keep the plain selectable look, at the user's request.
- **Interface text isn't selectable.** `style.interaction.selectable_labels` is off
  globally (`CimApp::new`), so a drag over Step, the frame readout or `(N Hz)` doesn't
  select it. What is worth copying opts back in: media names in the manager and the pane
  title's tooltip (`Label::selectable(true)`), the error / warning notices, and the Help and
  Debug windows (their `ui.style_mut()`). A new label that holds a path, an error or a
  figure to report does the same.
- **Only symbols the UI fonts can draw.** The fonts are egui's defaults plus the
  small `assets/cimicons.ttf` fallback (`app::app_fonts`) — far from all of Unicode. A
  missing glyph renders as a box or garbage, and it has bitten more than once: `→` (missing
  from the proportional face, present in the monospace one), `✕`, `↺`, `↗`, `🗑`, `●`
  (proportional). Before writing a symbol into a label, button, tooltip or locale string,
  check it — two tests fail on a missing one: `locale_text_has_glyphs` (every character of
  `locales/*.yml` in the proportional face) and `source_literals_have_glyphs` (every
  non-ASCII character in a source string literal, in either face). When the glyph isn't
  there, reword (`to`, `:`), or **paint the icon** (`widgets::icon_button`,
  `close_button`) rather than adding a font.
