# cim — Export (§10)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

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
- **Layers** (§19, `layers.md` 19.2.3) are drawn like the view draws them:
  the app's own shapes (`layer_shapes`), snapshotted per pane as an `LayerDraw`
  and redrawn for each exported frame by `ExportPlan::draw_layers`, after the
  resample and before the names — tessellated and rasterised (`raster::layer`) at the
  output's pixels per composition unit, over the image.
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
  corners are **black** background, as in the output — unturned, the image fills the box), the pane's **layers** over it (`pane_layer_shapes`, drawn in the cell's composition units and scaled into the box, as the export rasterises them; §19.2.3), with — when Add names is on — the label drawn by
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
