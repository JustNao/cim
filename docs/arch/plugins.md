# cim — Plugins (§20)

> Part of the architecture reference split out of `AGENTS.md`. Written as a
> design (Dec 2026); §20.8 says which kinds are built, and a section names files once
> its part is. "(user)" marks what the user decided; the rest is proposed.

---

## 20. Goals

Someone builds a plugin on their own and drops it in a folder; the shared cim, updated on
its own schedule, picks it up **without the plugin being rebuilt**, and a plugin that
fails to load changes nothing for cim (user). Speed comes first; a plugin that crashes
*while running* may take cim down (user). So plugins are **`cdylib`s over a C ABI**, as
the C++ operators already are (`imageproc.rs`). Set aside: a child process (a frame copy,
in exchange for containing crashes), WASM (too slow for pixels, no vendor libraries).

Kinds: a **format** (§20.3), a **layer** (§20.4), a **measurement** of a probe (§20.5), a
**DAI source** (§20.6). One library may provide several.

## 20.1 Finding and loading

- `config_dir()/plugins/<name>/` (the user's), then `plugins/<name>/` beside the
  executable (shared); the user's wins on the same name. **Never** the working directory
  or a media's folder: that would run whatever sits beside the images.
- `plugin.json` (`plugins/manifest.rs`): `name`, `version`, `description`, `abi`,
  `library` (a file name, or one per OS), `images` / `sequences` / `layers` (extensions),
  `dai` / `measure` (true when it provides some). Startup and shell
  completion read only this; the library is loaded at its first use.
- Not loaded (missing dependency or symbol, wrong OS, ABI too new): skipped, the reason in
  Settings, where each plugin can be switched off.
- A crash **while loading** would close cim at every launch: a marker file
  (`config_dir()/plugins-loading/<name>.<pid>.loading`, `library::Marker`) is held
  **locked** during the load and removed after. One found unlocked at startup is a load
  that never returned: that plugin stays off until switched on again. Opening its files
  then says so (`plugins::unused_for`).
- `cim --plugin-check DIR [FILE]...` (`plugins/check.rs`) loads the plugin in DIR, whatever
  is installed under its name, and tries it: shapes, times, the same samples backwards
  and from several readers at once, the time per frame.
- Never unloaded (as the operators: function pointers live in running jobs).

## 20.2 The ABI

- **Version 1, frozen with cim 1.4.0**: a plugin built for it keeps loading, whatever is
  added since. `abi::tests::version_1_never_moves` holds every field's place, and CI runs
  the examples **as built from the commit that froze it** against each release
  (`ci/check-plugins.sh`).
- So: append functions and fields, to structs that start with their `size` only (one
  without can never change); never change what a field means. A new struct crossing the
  boundary starts with a `size`, unless arrays of it are passed.
- One symbol, `cim_plugin_entry`, returning a `#[repr(C)]` table: ABI version, struct
  size, a nullable pointer per kind. Functions are only ever **appended**; cim reads no
  further than the size given, so an older plugin keeps loading.
- Only pointers, lengths and numbers cross. Neither side frees the other's memory: cim
  allocates a frame's buffer and the plugin decodes into it; variable-sized results
  (shapes, tables, texts) go out through callbacks cim hands over.
- `cim-plugin`, an SDK crate in this repository, hides it: a Rust trait per kind and one
  export macro, which turns a panic into an error. Plugins depend on it, not on cim.
- Every call runs off the UI thread (§17). An instance is used by one thread at a time.
  cim gives its thread budget (§5.1), as a plugin's own rayon pool is outside it.
- `Host::setting(key)` reads `proprietary.yaml`'s `plugins.<name>.<key>` (§12.2), so a
  plugin's private names stay out of its source too.

## 20.3 Formats

`Format::Plugin { id, sequence }`, after cim's own extensions (a plugin adds, it never
replaces); `media::image_exts` / `video_exts` list both. An `images` extension is a still or
one frame of a numbered run; a `sequences` one is a media per file (`Media::Plugin`), its
frame count known at opening. `DecodeReq::Plugin` goes to the decode pool, whose
`Reader::Plugin`s are pooled as a TIFF's, so one file decodes in parallel; a media opened
as `serial` keeps one reader, taken in order, as a video's. Samples are `FrameData`'s: u8 /
u16 / f32, 1 / 3 / 4 channels, decoded into a buffer cim allocated. The times feed
the timeline by time (§20.7).

Example: `plugins/examples/format-raw`. Measured on 60 frames of 2048 x 1536 u16 exported
as TIFF: as fast as the same frames in an uncompressed TIFF (1.05 s against 1.11 s).

## 20.4 Layers

For a **new type of information** (user), e.g. a dense vector map — not another reader of
boxes and points, which §19.2 covers.

- **A layer like any other in its pane's list**: `layers::load` opens a path whose
  extension a plugin lists (`plugins::layer_for`; a folder holding such files too) into a
  `Layer` with `plugin` set and no items. Hiding, opacity, order, removal, the watch and
  `--layer*` are then what they are for any layer. Never csv, json, txt or lst: a plugin
  adds, it doesn't replace. They are painted under the other layers.
- `open(path)`, `load(frame)`, `draw(data, view, options)`, `value(data, x, y)` (the
  tooltip, when no item is under the pointer). `load` gets the frame's rank, and its image
  file with the rank in it, for data stored per image. A frame's data is kept by cim
  (`plugins/layer.rs`, 256 MB a layer) and drawn from by several threads at once; loading
  uses several instances unless the layer is `serial`.
- `draw` gets the visible area and the zoom and gives **marks in image coordinates**
  (lines, arrows, dots, polygons, RGBA images under them), their widths in screen points.
  Text is left out: the export lays it out ahead, on the UI thread.
- **In the view** (`app/plugin_layers.rs`): asked on `Workers::plugin_layers` by
  `stage_plugin_layers`, for the staged frame and the ones `render_ahead` renders. The area
  asked is half as much again as the visible one on each side, so a pan rarely shows a bare
  edge; a drawing stays up while the next zoom's is made. Drawings are kept by frame and
  painted for the frame **on screen** (`PaneTex::front`).
- **In the export**: the same `PluginLayer::draw` and `mark_shapes`, on the export's
  thread, which waits (`export::PluginDraw`). Images are laid on the output by
  `ExportPlan::draw_picture` before the shapes, as `raster.rs` only knows the font atlas.
- Options (toggle, number, choice) are declared by the plugin, shown in the Layers window
  when its layer is selected, and **shared by all its layers** so they compare
  (`CimApp::layer_opts`; `--layer-option PLUGIN:KEY=F`).
- **`waits`**: the plugin says whether playback waits for its frame (user). If so the
  frame is committed with its layer (§7's lock-step); if not the image shows at once and
  the layer follows. Either way another frame's data is never drawn over the image, and
  the export always waits. A frame that fails to load doesn't hold playback; the Layers
  window says why.
- Measured in release on 1920 x 1080 u16, 4 cores, a layer that `waits`: with a vector every
  4 pixels, playback keeps the 50 and 200 fps asked, as without the layer (196 with the
  colour map). With a vector **per pixel** (16 MB a frame, 20 ms to load), 50 and 90 fps; its
  colour map too, 28 fps when 50 are asked, and **6 when 200 are**: the steps skipped to
  catch up land on frames not drawn ahead. Not fixed.
- Example: `plugins/examples/layer-vectors`. The SDK's `View::grid` picks the samples to
  draw, the same whatever the pan; `Canvas::map` colours no more samples than the screen
  has pixels.

## 20.5 Measurements

A figure over cim's own probes (pixel, zone, line): the pixels in, named values and an
optional curve out. A new *geometry* belongs in cim.

- `Measure` is stateless and called from several threads at once: `info()` (the probes it
  is for, its values' names, its curve), `measure(area)`, `curve(area)`, the last asked only
  when the curve is on screen. `"measure": true` in `plugin.json`; the names come from the
  library, loaded on a worker when the Probe panel is open (`plugins::measures`).
- **An area is not a copy** (`plugins/measure.rs`, speed): a zone is its bounding rectangle
  read in the frame through a stride, native samples and channels; a turned zone comes with
  a mask of its pixels. A line is one row of samples, the ones `profile::line_points` plots.
  A pinned pixel is `PROBE_PIXEL`, the whole frame a zone. `Area::intensity` is cim's own
  colour rule (Rec. 709).
- NaN is "nothing to say here", also what cim gives where a probe isn't one it is for.
- **Over time** (`app/measure.rs`): `Metric::Plugin(id, rank)`, picked beside the built-in
  statistics; the same series as theirs (frames in memory, the shown one first), kept by
  plugin, on `Workers::plugin_measure`.
- **Frame** (`app/plugin_measures.rs`, `probe_graph::plugin_graph`): picked under
  **Measurement**, its values are the legend's columns for the selected probe, and its curve
  replaces the graph, every probe of that kind on it. Curves of other lengths or spacings
  are read on one axis (`on_one_axis`). A plugin without a curve leaves cim's graph.
- Both workers are apart from cim's statistics, which a slow plugin doesn't hold.
- Not saved, as the panel's other choices; the agent's `measure` gives cim's own only.
- Example: `plugins/examples/measure-sharpness`.

## 20.6 DAI sources

For finding, reading and joining DAI in ways too particular for §9.1 (user): several files
for one media, joined by row or by a key (a time), of different lengths (50 Hz video, 25 Hz
data).

- `Dai::load(request)`, stateless, is asked **before** the built-in lookup, on the DAI
  worker (`plugins::dai_table`, from `dai::loader`), with the media's files and those named
  with `--dai` (repeatable for one media, runs expanded). It may **decline**: the next
  plugin is asked, then cim looks. One that fails says why in the status line, and cim
  looks as well. As a `"dai": true` plugin is asked for **every media opened**, it must
  decline on names alone.
- It returns **one table, a row per frame** (`Table::joined`, bound as `Binding::Rows`):
  the window, graphs, filter, rotation and export need nothing new. The video's own DAI
  gives the rows, so a frame count not discovered yet doesn't matter. The table goes by
  the plugin's folder name where a DAI file's would show; its rotation column is found by
  the csv names, then the yaml ones.
- It may name a **time column** and its unit (`Table::time`, for §20.7).
- **The join is in the SDK** (`Join`), so a plugin only says what to join: by key or by
  rank (`by_row(2.0)`: 25 rows onto 50), a clock offset, a largest gap, and **a rule per
  column**: `Linear`, `Nearest`, `Previous`, `Angle(turn)` (a linear mean across a half-turn
  points the wrong way) or `Skip`. Without one, a column with decimals is linear, whole
  numbers and texts take the previous. Nothing is extrapolated: outside the data, or in
  too long a gap, a cell is empty. Whole-number keys are compared as such, a clock in
  nanoseconds not fitting in a float.
- A cell not taken on its own row is **marked** (`Dai::filled`) and shown as such, as cim
  shows values as they were recorded and this one wasn't: `~` and italics in the table, `~`
  in the graph's readout and a hollow dot where dots are drawn.
- Example: `plugins/examples/dai-join`, by time, its column names from `proprietary.yaml`.

## 20.7 The timeline by time

In cim, not in a plugin (`src/timeline.rs`, pure; `app/times.rs`). A 25 Hz sequence beside
a 50 Hz one by frame number runs twice as fast and stops half-way; by time it holds each
frame for two positions.

- **A position stays a frame of a reference media**: the highest rate (within a percent,
  the Control first), or the one picked. The transport, the loop, the step and the command
  line keep their meaning; `loop_control()` is the reference while it is on. Any synced
  media with times takes part, a media without follows by number.
- **On by itself once two synced media have times that meet** (user); the frame bar's
  **Time** goes back to frame numbers. Media whose times never meet the reference's
  (another clock) go on by number, with a note pointing to the offset: shown as nothing,
  they would vanish without the user having asked for anything. Asked for
  (`--sync-time 1`), they do show nothing.
- **Times** (`Clock`, whole nanoseconds: a float loses its precision on a clock counting
  from 1970), from the first there is: the DAI column the user picked, the file's own (a
  plugin's format), a DAI plugin's (`Table::time`), `proprietary.yaml`'s `dai.time` names
  with `dai.time_unit` (§12.2) — `Dai::times`. Date-and-time text is read as it is
  (`parse_date`). A frame without a time goes with the one before. Times that go
  backwards make no clock: the media follows by number and the DAI window says why.
- **The offset** (user: typed by hand) is added to a media's times: in the DAI window,
  `--time-offset`.
- **The map** (`TimeMap`): for each position a media's **last frame at or before** that
  time, a thousandth of an interval early to forgive rounding. After its last frame it
  shows it for one interval of its own (the median one), then **nothing** (user), as
  before its first. `tone::synced_index` takes the map, for the view and the export alike;
  `timeline_frame` / `timeline_position` go from a position to a frame and back (the DAI
  window's jumps, the DAI filter's frames as positions: `DaiFilter::placed`), and
  `TimeMap::reach` tells how far a media still being discovered lets playback go.
- **Nothing shown** is `CimApp::blank_at` / `blank` beside `frame_disp`, which still gives
  a valid frame for whatever only needs one; the export's is `SourceInput::blank_at`. A
  Compute pane is blank when an input is. `pane_texture`, `region_of` and `shown_frame`
  give nothing then, so the image, the readouts and the statistics follow. The pane says
  when it starts or how long ago it ended.
- Clocks and maps are made on a worker (`Times::worker`). The last ones stay until the
  next land, and **the timeline stays on the frame shown** when they change
  (`install_maps`), the loop window too. A `--frame` given with `--sync-time` is a
  position of the timeline to come (`Times::restored`).
- **Recorded** (user: an option, beside the fps slider when the driven media has times):
  each step lasts what its two frames are apart (`nth_step_secs`), a long pause waited
  out and counted down. Across the loop's end, or what the DAI filter keeps out, the usual
  interval. An exported video keeps its set fps.

## 20.8 Phases

| Phase | Content | Status |
|---|---|---|
| 1 | ABI, SDK, loader, Settings list, `cim --plugin-check DIR`; formats, one example | done |
| 2 | Layers, a vector map as the example | done |
| 3 | DAI sources and the SDK's join, an example joining two rates | done |
| 4 | The timeline by time (no plugin needed) | done |
| 5 | Measurements | done |
| 6 | The skill (`.skills/cim-plugin/`), the examples checked by CI, ABI frozen at 1 | done |
