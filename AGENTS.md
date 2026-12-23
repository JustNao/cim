# cim — Architecture & Reference

> **cim** ("Compare Images & Media") is a lossless side-by-side viewer for still
> images, multi-page TIFF sequences and videos, built with `egui`/`eframe`. It targets
> pixel-accurate comparison: native bit depth is preserved, values are readable
> under the cursor, and the same view/timeline can sync across panes.

This file is what every session loads: build, source layout, invariants,
conventions and UI rules. The rest of the architecture reference lives in
`docs/arch/`, **read on demand** — open the file for the subsystem you touch
before changing it, and keep it (and this file) in sync when subsystems change.
Section numbers are unchanged, so a `§N` in the code, the docs or a commit
names the same text:

| § | Subject | File |
|---|---|---|
| 1, 2 | Build / run / test, source layout | here |
| 3, 4 | Data model (`media/`), lazy length discovery, fast scan, offset tokens | `docs/arch/data-model.md` |
| 5, 5.1, 6 | Decode pool, CPU thread budget, frame cache / LRU, bulk loads | `docs/arch/decode.md` |
| 7, 7.1–7.4 | Rendering: staging & commit, adaptive regions, tone modes, operators, GPU (shelved), percentile memo, render-ahead | `docs/arch/rendering.md` |
| 8, 8.1 | View / sync model, transport, playback pacing, timeline hover preview | `docs/arch/view.md` |
| 9 | Modes & canvas: panes, chrome, overlays, Transformations / histogram / LUT, zone, line, probes & Probe panel, Pipette, Compute & Surface | `docs/arch/canvas.md` |
| 9.1 | DAI (auxiliary per-image info), its window and filter | `docs/arch/dai.md` |
| 10 | Export (parity rule, plan, layouts, labels, headless) | `docs/arch/export.md` |
| 11 | CLI & entry | `docs/arch/cli.md` |
| 12, 12.1–12.3 | Settings, localisation, proprietary names, profiles, help | `docs/arch/settings.md` |
| 13 | The update loop, repaint pacing | `docs/arch/update-loop.md` |
| 14 | Invariants & gotchas | here |
| 15 | Performance notes, network mounts | `docs/arch/performance.md` |
| 16 | Testing | `docs/arch/testing.md` |
| 17, 18 | Conventions, UI design | here |
| 19 | Layers (boxes / points from csv: annotations, algorithm outputs, agent marks) — design & roadmap | `docs/arch/layers.md` |
| 20 | Plugins (formats, layers, DAI sources, measurements), the timeline by time | `docs/arch/plugins.md` |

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
- **Version:** what cim shows is `env!("CIM_VERSION")`, never `CARGO_PKG_VERSION`: `build.rs`
  sets it from the environment's `CIM_VERSION` (`build_utils/build.sh` asks for it), else
  from `Cargo.toml`.
- **CI:** `.github/workflows/build.yml` builds Windows + Linux (glibc 2.28 via
  Debian buster) release artifacts on `v*` tags. Each job then tries the example
  plugins with the binary it built (`ci/check-plugins.sh`): this tree's, and those of the
  commit that froze the plugins' ABI (§20.2).
- **Deps (`Cargo.toml`):** `eframe` 0.38 (glow + wgpu, default features off — see the comments there), `wgpu` 30, `image` 0.25 (only the `png`/`jpeg`/`bmp`/`webp`
  features — TIFF and JPEG 2000 have their own decoders), `tiff` 0.11, `rfd` 0.14,
  `serde`/`serde_json`, `directories` 5, `anyhow`, `libloading` 0.8 (runtime load
  of the optional proprietary C++ operators — **no** C++ compiler needed to build
  cim; see `INTEGRATION_CPP.md`), `rust-i18n` 4 (UI translations, §12), `interprocess` 2.4 (the agent's channel:
  Unix socket / Windows named pipe, pure Rust; with `libc` on Unix, `widestring` on
  Windows). Export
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
                 dispatch, plus image_exts / video_exts (cim's and the plugins').
    plugin.rs    A plugin's sequence as a media (§20.3): PluginSeq, whose frame
                 count is known at opening.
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
  plugins/       Plugins (§20): libraries built apart, over the C ABI of
                 crates/cim-plugin.
    mod.rs       The table of plugins found at startup (init, format_for), a
                 plugin's state and its first load (Plugin::api).
    manifest.rs  plugin.json. library.rs: loading, the host's functions, the
                 marker by which a load that crashed cim is known next time.
    format.rs    FormatReader: one open file of a plugin's format, checked.
    dai.rs       A plugin's DAI (§20.6): its table, asked before cim's own lookup.
    layer.rs     PluginLayer: one open layer file, its frames' data cached, a
                 frame drawn as plain data (Drawing).
    measure.rs   PluginMeasure (§20.5): what a plugin measures of a probe's pixels,
                 handed over in place.
    check.rs     `cim --plugin-check DIR [FILE]`.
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
  layers/        Layers (§19), pure and unit-tested:
    mod.rs       Item / Shape (boxes, oriented or not; points with a vector;
                 polygons; a skeleton's points; whole-image labels), Layer (per
                 frame / per image stem / every frame / per line of a .txt list, by
                 rank), the column Schema (proprietary.yaml's `layers:` then public
                 names), the csv reader, the class tables and the loader worker.
    json.rs      JSON annotation documents (annotation groups, image or video
                 frames, bbox / obbox / WKT polygon / keypoint / skeleton /
                 classification; an agent's line / arrow / cross / circle /
                 text) and the WKT ring and line readers.
  dai.rs         Auxiliary per-image information (DAI, §9.1): the csv / yaml found
                 beside a media's files — name matching, the typed Table/Value model,
                 file→row Binding, and the DaiLoader worker thread.
  watcher.rs     Off-UI-thread source-file signer for the auto-reload watch
                 (sign_paths / FileWatcher, §9) — file I/O off the paint path.
  channel.rs     The agent's control channel (§19.4): the user's private endpoint
                 (a Unix socket by host name, a Windows pipe), held as the lock,
                 taken back from a crashed cim; newline JSON requests, handed
                 to the UI thread (Request / Reply).
  mcp.rs         `cim --mcp` (§19.4): the agent's MCP server on stdio, a bridge to
                 the channel — tools, capture as an image, starting cim when none
                 answers, the session's layer tag, `reply` into the user's chats.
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
  timeline.rs    The timeline by time (§20.7), pure and unit-tested: a media's Clock
                 (when each frame was taken), the TimeMap (which one each position
                 shows, or none), units and dates.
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
                 Surface pane from the shapes the pane paints (§10), and lays
                 the layers over the image (`layer`, transparent; §19).
  testutil.rs    #[cfg(test)] synthetic fixture generators (multi-page TIFF, PNG
                 runs, bilevel-mask TIFF) so fixture-driven tests run anywhere.
  app/           The CimApp type (egui App), split by concern:
    mod.rs       State struct + sub-structs (Export/Playback/StatusLine/
                 RegionSel/LineSel/PaneTex/Watch/Deferred), consts, new(),
                 per-pane state resolution, the update loop (tick / draw_modals /
                 apply_deferred).
    agent.rs     An agent's channel requests (§19.4): open / state / set_view /
                 set_layer (an in-memory `agent:` layer) / capture (the export's
                 composition, off-thread, once the view settled).
    agent_measure.rs  An agent's `measure`: a region's, line's or probe's numbers, on
                 one frame or a series, decoded and scanned on its own thread.
    chat.rs      The user's chats with the agent (§19.4): General / a probe's /
                 an annotation's, kept when closed; the Agent panel; chat_wait
                 (held for a harness), chat_status (the agent at work) and
                 chat_reply.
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
    layers.rs     A pane's layers (§19): request / install off-thread,
                 layer_shapes (the one drawing of a frame's items, tags included)
                 painted by draw_layers (+ hover tooltip) and snapshotted for
                 the export (export_layers), and the Layers window (layers,
                 display + the selected layer's kind, opacity, classes).
    plugin_layers.rs  The layers plugins draw (§20.4): asked per frame and zoom on a
                 worker, gating the commit when playback waits for them, painted
                 and exported by the same mark_shapes.
    plugin_measures.rs  Plugins' measurements on the Probe panel (§20.5): the list,
                 the Frame tab's readings.
    dai.rs       A pane's DAI: request on open/reload, apply on landing, and the
                 camera rotation it adds (dai_rotation / dai_rotation_track).
    dai_panel/   The DAI window: state and layout (mod.rs), the column list and the
                 rotation-column picker (columns.rs), the lanes (graph.rs), the
                 table and dai_jump (table.rs), the filter side (filter_ui.rs).
    times.rs     The timeline by time (§20.7): the panes' clocks and maps (made on
                 a worker), the reference, what shows nothing (`blank`), the frame
                 bar's controls.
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
    notice.rs    Notices: a popup offering an action (a line, a button with its shortcut,
                 a cross), sliding in from a side for a few seconds (§18).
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
crates/
  cim-plugin/    The plugins' SDK and the ABI cim shares with them (§20.2), without
                 dependencies: abi.rs (the tables), a trait per kind, export_plugin!.
plugins/
  examples/      One example per kind, a workspace of its own: built as an outside
                 plugin is (the tests build them too).
.skills/
  cim-plugin/    SKILL.md: how to write a plugin, for any agent. **Read it before writing
                 one**, and keep it true when a trait or --plugin-check changes.
harness/
  opencode/      cim-chat.ts: an opencode plugin taking the user's chat messages
                 into the session that drives cim (§19.4); its README.
```

`CimApp`'s methods live in sibling `impl` blocks marked `pub(super)`; shared types
(`Mode`, `Pane`, the field sub-structs, consts) and free helpers live in
`app/mod.rs`, reached via `use super::*` (canvas submodules use `crate::app::*`,
being one level deeper). Many CimApp fields are grouped into sub-structs —
`self.export.*`, `self.playback.*`, `self.status`, `self.region_sel` /
`self.line_sel`, and per-pane `pane.tex` (a `PaneTex` owning the commit swap) /
`pane.watch` (a `Watch`).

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
  stroke). Heights too: a resizable window whose content fills `available_height` (or a
  guess at what is left) grows a pixel or more a frame — the Agent window's thread did.
  Split a window's height with `Panel::bottom(..).show(ui, ..)` for what is sized by its
  content and `CentralPanel::default().show(ui, ..)` for the rest. Guarded by
  `headless::the_transform_panel_does_not_grow`, `the_agent_window_does_not_grow` and
  `no_window_grows_by_itself` (every panel, alone, 40 frames).
- Every `egui::Window` is built with `.fade_in(false).fade_out(false)`, and every
  floating `egui::Area` (LUT editor, export preview, op params, compute controls,
  toolbar/frame-bar overlays, tool rail, timeline preview) with `.fade_in(false)`: panels
  appear and vanish at once. Keep that on new ones. (The tool rail slides away, at the user's
  request, but appears at once and doesn't fade.)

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
  what they had anew. A side a window opens on the left or right is as wide as the window was
  floating (user, Dec 2026; within `MIN_SIDE` and `MIN_REST`), on the top or bottom
  half of what the panes had, and a window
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
- **Notices (`app/notice.rs`).** To tell the user of something they can do now, call
  `CimApp::notify` with a `Notice`: a line of text, a button's label, the `Action` it applies
  (its shortcut, as bound, shows in the button) and the `Side` it comes from. It slides in
  from under the bar there (clipped to what the bars leave), centred on the whole window, and
  rests clear of the pane headers and footers; it stays `HOLD_SECS`, as long as the pointer is
  on it, and goes at once (user, Dec 2026). One at a time, the others queued; not drawn while
  the UI is hidden. `Notices::dismiss(action)` once the action is done some other way. No
  countdown: it would repaint all along.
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
