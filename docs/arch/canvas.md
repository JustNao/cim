# cim — Modes, central drawing, probes, Compute panes (§9)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 9. Modes & central drawing (`app/canvas/`)

`Mode = Grid | Single | Ab`. `draw_central` dispatches: **Grid** lays out
`grid_cells` and `draw_pane` per cell (`draw_grid_panes`; ctrl-drag reorders via
`drag_src` + `finish_reorder`, live — below); **Single** fills with `current`; **A/B wipe** (`draw_ab`) splits
`slot_a`/`slot_b` at `ab_split` (draggable divider), pan/zoom acting on the side
under the cursor.

**The image is painted after the pane's input** (`draw_pane`, `draw_ab`): the
pan / zoom / divider of this frame's input are applied first, then the image and
everything over it are painted with the view they left. Painted before, the image
lagged a frame behind what is drawn after the input (layers, kept probes, the
zone) while dragging. `ui.interact` paints nothing, so the paint order is unchanged.
Guarded by `headless::a_dragged_image_and_its_layers_move_together`.
The grid runs **every pane's input before painting any** (`pane_input`, then
`paint_pane`): panes sharing a view (`shared_view`) then all paint the one this
frame's pan or zoom left. Painted in turn, a pane before the one dragged showed the
view a frame behind it. Guarded by
`headless::synced_panes_move_together_on_the_frame_of_the_drag`.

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

**A plugin's measurement** (§20.5) can take either tab: under **Measurement** on Frame, beside
the built-in statistics on Over time.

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
