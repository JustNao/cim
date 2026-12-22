# cim — Layers: annotations, algorithm outputs, agent marks; plugins (§19) — design & roadmap

> Part of the architecture reference split out of `AGENTS.md`. This file is
> both the **design** decided with the user (Dec 2026) and the **roadmap** for
> the work still to do, so another session can pick it up. Keep the "Status"
> lines current as phases land.

**Naming** (user, Dec 2026): the feature is **Layers** (*Calques*) — what it shows is
not only annotations but algorithm outputs and, over MCP, an agent's marks. The UI,
the command line (`--layer`, `--layer-*`), `proprietary.yaml`'s `layers:` section and
the code (`layers.rs`, `app/layers.rs`, `Pane.layers` / `layer_*`) all use the name;
the first one (`annotations`) was dropped without aliases while the work was early.

---

## 19. Goals

Two wishes that share one core:

1. **Plugins.** Let people use cim for needs outside its image-comparison
   philosophy without touching cim's foundations for each one: first an
   **object-detection annotation** viewer (boxes, oriented or not; points of
   interest, optionally with a vector), later pixel processing (new tones / LUT
   kinds).
2. **An agent can show things.** An agent (Claude, via a CLI or MCP) opens cim
   on images / sequences and adds marks for the user: zones, distances, points,
   arrows, crosses, text.

The common core is the **layer** (*calque*): a declarative list of
geometric items in **image coordinates**, per frame, that **cim draws itself**.
Plugins and agents never draw: they *supply data*. Reasons:

- Rust has **no stable ABI**: a separately built library cannot exchange `Vec`,
  `String` or egui types with cim; only plain C, WASM or another process can.
- The **export parity rule** (§10): whatever is on screen must come out the same
  in the export. cim can redraw data; it could not replay a plugin's own drawing.

## 19.1 The layer (core, in cim)

- **Item**: a shape + `class` + `score` + `object` id (tracking across frames)
  + every other column of its row as metadata (shown on hover, nothing to
  configure).
- **Shapes** (v1): `Box { cx, cy, w, h, angle }` (oriented when `angle ≠ 0`;
  radians internally, clockwise on screen since image y points down) and
  `Point { x, y, vector: Option<(dx, dy)> }` (the vector drawn as an arrow, with
  a display scale). Later: polyline / distance, polygon, text, cross / arrow
  markers for the agent. **Instance segmentation is set aside** (user, Dec 2026);
  when it comes, a mask is a label image beside the csv (pixel = object id),
  drawn as a raster layer, not RLE.
- **Layer**: one source file (or folder) attached to a pane: items per frame,
  plus items valid on every frame. A pane may carry several layers (ground
  truth, prediction A…).
- **Drawing**: vector, at screen resolution, through the same image→screen
  maps as the probes (`rot_img_to_screen`, so rotation, Grid / Single / A/B
  work); colour per class from a categorical palette (`theme.rs`); the class
  (and score) drawn as a tag on the box; hover hit-test → tooltip with the
  metadata.
- **Not the raster overlay.** The existing `OverlaySpec` (another media's
  pixels tinted over a pane) stays as it is. At most, later, the UI may list it
  with the annotation layers in one "Layers" list (one show/hide, one order).
  Probes stay separate too (measurement tools tied to statistics); the layer
  reuses their drawing primitives (dashes, tags).

## 19.2 Reading annotations: csv first, mapping in `proprietary.yaml`

The user's annotations are **csv**, in two layouts:

- **one csv per image**, one row per detection — matched to its image by name
  (same stem; the folder given with `--layer`);

No extension is asked for, at the user's request (Dec 2026): a layer file is a JSON
document if named `.json` or if it starts with `{` / `[`, else a csv, whatever its name
(`is_json`); a folder binds every file in it but hidden ones and media files
(`is_layer_file`) — only those of `proprietary.yaml`'s `layers.extensions` when it lists
any; the file dialogs have no filter, and `--layer`, `--layer-ontology`,
`--layer-mapping` complete any file (`cli::complete_file`).
- **one csv per sequence**, with a **frame index** column and an **object id**
  column tracking an object through the sequence.

JSON comes later, for the agent (19.4); both fill the same model.

Columns are named through a `layers:` section of `proprietary.yaml`
(§12.2) — the real names stay out of the source. Two levels:

1. **Simple fields**: a list of column names tried in order, the first present
   in the header wins (exactly like `dai.csv_rotation`).
2. **Geometry**: a list of **forms**; a form is a coherent set of columns and is
   used only when **all** its required columns are present; the first complete
   form wins, decided **once per file from its header**, not per row (no mixing
   one convention's `cx` with another's `w`). Boxes and points are looked for
   separately, so one file may hold both.

The yaml reader (`dai::yaml_entries`) has no lists of mappings, so forms are
**named mappings**, tried in file order; a form's kind is its `form:` key, or
its name when that is a kind:

```yaml
layers:
  frame:  [frameIndex, frame]       # sequence csv: frame column (0-based)
  frame_base: 0                     # 1 when the files count frames from 1
  object: [trackId, objectId]
  class:  [className, label]
  score:  [confidence, score]
  box:
    center_size:                    # cx, cy, w, h (+ angle → oriented)
      cx: [boxCenterX, cx]
      cy: [boxCenterY, cy]
      w:  [boxWidth, w]
      h:  [boxHeight, h]
      angle: [boxAngle]             # optional
      angle_unit: deg               # deg (default) | rad
    corners:                        # x1, y1, x2, y2
      x1: [xmin]
      y1: [ymin]
      x2: [xmax]
      y2: [ymax]
  point:
    xy:
      x: [poiX]
      y: [poiY]
      dx: [vx]                      # optional vector, as dx/dy …
      dy: [vy]
      angle: [direction]            # … or angle/norm
      norm: [speed]
      angle_unit: rad
```

**Built-in forms** (public names — `cx/cy/w/h/angle`, `x_center…`, `xmin…`,
`x/y`, `dx/dy`…) ship in the code, after the yaml's, so a generic build reads
common files with no configuration. Separator detected (`;` like the DAI, `,`,
tab); a decimal comma is read when the separator is `;`.

## 19.2.1 In the app (phase 1)

- `Pane.layer_files` (the paths named, in layer order) and `Pane.layers` (the
  layers read). `CimApp::request_layers` (`app/layers.rs`) sends the paths to the
  `Workers::layers` `KeyedWorker` (`layers::loader`), on open from the command line
  and on reload; `pump_layers` installs what lands, a file that failed noted on the
  status line. The headless settle waits for it (`headless_settled`).
- `draw_layers` runs beside `draw_kept_probes` (Single / Grid and both A/B
  sides), before them so probes stay on top: the frame shown (`frame_disp`) picks
  a sequence csv's rows, the image file's stem (`Media::local_file`, else the
  pane's file) a folder's per-image csv. Colour `theme::layer_color` of
  `Item::colour_key`; boxes as closed outlines, points as circles, vectors as
  arrows (scale 1); the hovered item (`layers::in_convex` on the screen corners,
  or within `POINT_HIT` of a point) drawn thicker and its csv row shown in a
  tooltip. Not on a Surface pane.
- `--layer` is the view command's (`view_command`); guarded by
  `headless::layers_load_and_round_trip_through_the_view_command`.

## 19.2.2 The Layers window (phase 2)

- `PanelKind::Layers` (`app/layers.rs`, `draw_layers_panel`; a rail button —
  two sheets, whatever kind of marks they hold — shown whenever media is open, as
  the panel is where a layer is added without the command line). Four sections,
  each a `group_header`: **Layers**, **Display**, **Opacity**, **Classes**;
  Display and Opacity start folded (user, Dec 2026).
- **Layers**: each media (its colour square, a **+** opening **File… / Folder…**
  for it — `rfd`, `add_layer`; a media without layers, **Add layer…**), then its
  layers: an eye (`Pane.layer_hidden`, by path, so removing a layer never shifts
  another's state), the kind glyph (`Glyph`: the one `layers::Kind` it holds, a
  points layer with vectors as such, else *mixed*; hover: each kind's count), the
  name, the item count, errors / not drawn on a line under it, a cross removing
  it while the row is hovered. A click on a row selects it (`CimApp.layer_sel`:
  pane id and path, per session).
- **Display**: what every layer goes by (colour, least score — off while no layer
  is scored —, the tag's fields and the files' columns, through a **Column**
  menu), then a box per kind of the selected layer that has a size
  (`Kind::default_size`): an outline's width (box, polygon, line) or a mark's
  radius (point, skeleton), and a points layer's vector scale —
  `Display.sizes`, one per kind, so every layer of a kind takes it; nothing to set
  for labels and an agent's marks.
- **Opacity**: a slider per layer (`Pane.layer_alpha`, by path as the eye;
  absent = 1). `layer_shapes` fades each layer's outlines and tags by it
  (`Color32::gamma_multiply`); a layer at 0 is left out, not hovered.
- **Classes**: the ontology and mapping (**Load…**, the file's name, a cross
  clearing it), **By** (the class set: Id only where some item has a class id,
  `Layer::classed`; the group set shown as *Mapping*), then the classes present,
  by count or A-Z (`layer_class_by_count`), filtered (`layer_class_filter`);
  **All / None** act on the classes listed. Up to ten rows (`CLASS_ROWS`), asked
  as the scroll area's least height so the window grows to them, then it scrolls.
- The **Object id** tag is off while no item has one (`Layer::objects`).
- `CimApp.layer_view: layers::Display` — one for every pane: hidden classes
  (`""` = items without one), `min_score` (an unscored item always shows; the
  slider's last value is kept across runs, `Config::layer_min_score`, so the view
  command says it whenever it or that isn't 0),
  `vector_scale`, `sizes` (per `Kind`), `colour: ColourBy` (class else object, or object else class;
  `layers::key_of`). `Display::keeps` is the filter `draw_layers` applies.
- What the panel lists is summed once per layer at load (`Layer::summarise`:
  classes and counts, items per `Kind`, `scored`, `vectors`), never per frame.
- View command: `--layer-off N=K` (K = place in the pane's list),
  `--layer-hide-class NAME`, `--layer-min-score`, `--layer-vector-scale`,
  `--layer-size KIND=F` (per `Kind::token`), `--layer-opacity N=K=F`,
  `--layer-colour`; only what differs from the default, and only while some
  pane has layers.

## 19.2.4 Classes, tags, hover (Dec 2026)

- **Ontology and mapping** (`layers::ClassFiles`, `CimApp.layer_classes`, for every
  pane; `--layer-ontology`, `--layer-mapping`, the panel's **Load…**): the
  ontology names each class id, the mapping groups the classes (by id, else by
  name) — another set of classes: custom groups. Each a csv whose columns the
  `Schema` names (`ontology.id` / `ontology.name`, `mapping.from` / `mapping.to` in
  `proprietary.yaml`, then public names), or two headerless columns
  (`layers::read_table`); ids compare as written, a whole number plainly (`3.0` is
  `3`, `class_key`). Read on the layers' worker with the layers
  (`Job.classes` → `ClassTables`), applied at load (`Item.name`, `Item.group`); a
  change re-reads every pane's layers (`set_layer_classes`).
- **Class set** (`layers::ClassSet`, `Display.classes`, `--layer-classes`): the
  class the items go by — tag, filter, colours, the panel's list — the csv's
  **Id**, its **Name**, or its **Group**, each falling back on the one before.
  Summed per set at load (`Layer.classes[set]`). A new mapping switches to Group,
  a new ontology from Id to Name.
- **Tag fields** (`layers::TagFields`, `Config.layer_tag`, the user's, kept across
  runs; not in the view command): class, object id (`#7`), score, then the cells
  of columns read as nothing else (`Role::Other`, `Layer.columns`), in that order.
- **Hover**: the columns placing the shape (`Role::Geometry`: box and point
  coordinates, angle, vector) are left out of the tooltip (`Row::pairs`), the
  name and group are added. Where items overlap only the **top** one (the last
  drawn) is hovered, drawn thick, and drawn last (`layer_shapes`; guarded by
  `only_the_top_item_under_the_pointer_is_highlighted`).
- **L** (`Action::ToggleLayers`) shows / hides the window.
- **Colour by layer** (`ColourBy::Layer`, `--layer-colour layer`): each item takes
  the colour of its layer's place in the pane's list (`Display::colour_key(item,
  rank)`; hidden layers keep their place, so a colour never moves), shown as a
  swatch by each file in the window — ground truth and an algorithm's output told
  apart on one image.

## 19.2.5 Re-read when rewritten (phase 4)

- Always on while a pane has layers (no toggle: they are small, and an algorithm
  run again or an agent rewriting its marks is the point): `poll_layer_watches`
  (`app/layers.rs`) asks `Workers::layer_watch` for the signature of every file the
  pane's layers read — `layers::watched_files`, on the worker: a folder's csv, a
  list and its lines, the ontology and mapping (`layer_watch_paths`); a file not
  there is left out, so one appearing changes the signature. At most every
  `WATCH_POLL`, backing off with the file count (`watch_interval`), as the media's
  Auto-reload does (§9), whose signing it shares (`watcher::sign_paths`).
- A change that then holds still `WATCH_DEBOUNCE` re-reads the layers
  (`request_layers`, which takes the next signature as the new baseline); the
  media is not reloaded, and the layers shown stay up until the new ones land.
- Guarded by `headless::rewritten_layer_files_are_read_again`.

## 19.2.6 JSON annotation documents (Dec 2026)

The user's canonical format (an image and a video JSON Schema, Dec 2026), read by
`layers/json.rs` for any `.json` layer (a file, a folder of per-image ones by stem,
a line of a `.txt` list):

- **Groups** (`annotation_groups`, one annotator's or tool's pass each, `group_id`):
  a document of several opens as **a layer per group** — `pump_layers` rewrites the
  path into `doc.json#gt`, `doc.json#model`… (`split_groups`, in place, hidden if
  the document was) and reads again; `layers::split_group` takes `path#group` apart
  (a file really named so wins). So groups compare as two files do: hidden,
  coloured by layer, `-r` with one each.
- **Annotations**: flat for an image (`annotations`: every frame), by frame for a
  video (`frames[].frame_index`, 0-based). `class_id` is the class (named by the
  ontology, §19.2.4), `track_id` the object; `attributes` go to the row (hover,
  tag columns) — one the schema calls a score (`confidence`, `score`…) is the
  item's score. Metadata (ontology id, annotator, review status, tools) is not read.
- **Geometry** (`data.type`): `bbox` `[xc, yc, w, h]` and `obbox` (+ angle, degrees,
  turned as the csv's) → `Shape::Box`; `polygon`, a WKT `POLYGON` / `MULTIPOLYGON`
  → `Shape::Polygon` (`wkt_lists`: every innermost ring, holes included, inside by
  even-odd, `in_rings`); `keypoint` → `Shape::Point`; `skeleton` → `Shape::Points`
  (its nodes; the schema gives no edges); a polygon's and a line's points also as plain
  lists (`point_lists`: `[x1, y1, …]`, `[[x, y], …]`, or several of them); `classification` → `Shape::Label`, its tag
  stacked in the image's corner. `issue` and `timestamp` (and an unknown type) are
  counted, not drawn (`Layer::skipped`, "N not drawn" in the window).
- Read leniently with `serde_json::Value`: a missing field leaves its part out; only
  a document with neither `annotation_groups` nor `annotations` / `frames` fails.
- Guarded by `layers::json::tests` and `headless::a_json_documents_groups_open_as_layers`.

## 19.2.7 An agent's marks (phase 7b)

cim-only `data.type`s in the same documents (§19.4), read by `layers/json.rs`, ignored
by other tools; a malformed one (too few numbers, a one-point line, a negative
radius, an empty text) is skipped like an unknown type:

| `type` | `coordinates` | Shape |
|---|---|---|
| `line` | WKT `LINESTRING` / `MULTILINESTRING`, or a flat `[x1, y1, x2, y2, …]` | `Shape::Line { parts }`: open polylines |
| `arrow` | `[x1, y1, x2, y2]`, head at the second point | `Shape::Arrow` |
| `cross` | `[x, y]` | `Shape::Cross` |
| `circle` | `[cx, cy, r]`, `r` in image pixels (scales with the zoom) | `Shape::Circle` |
| `text` | `[x, y]`, the text's bottom-left, with the string in `data.text` | `Shape::Text` |

- A line's or an arrow's **length** (image pixels, all parts summed) is a `length`
  cell of its row: on hover, and offered for the tag (§19.2.4) — a distance reads as one.
- Drawn by `layer_shapes` like every item (class colour, tag, thicker when hovered;
  the export rasterises the same shapes, §19.2.3). A cross has a fixed screen size
  (`CROSS_R`), as a point's mark; a text is drawn as a tag of its own (`tag_rect`),
  the item's tag above it, and the export lays its string out with the tags
  (`export_layers`). Hover: within `POINT_HIT` of a line's or an arrow's segments
  (`layers::path_distance`), inside a circle's disc, on a text's box.
- A text is data, drawn in the UI fonts as they are: a character they lack shows as a
  box. The agent is told so (19.4) rather than cim shipping more fonts.
- No style yet: an agent picks colours through `class_id` (or colour by layer). An
  optional `style: {color, width}` is left for phase 8.
- Guarded by `layers::json::tests::an_agents_marks_are_read` and
  `headless::an_agents_marks_draw_hover_and_export`.

## 19.2.3 In the export (phase 3)

- One drawing for both: `layer_shapes` (`app/layers.rs`) builds the shapes of a
  frame's items — outlines, circles, arrows, tags — and the view paints them
  (`draw_layers`, adding the hover) while the export rasterises them. The export
  preview draws them too (`pane_layer_shapes`, shared with `draw_layers`): in the
  cell's composition units through the image's turn, then scaled into the box
  (`TSTransform`, as a Surface's drawing), so outlines and tags keep the size
  relative to the image the export gives them (`the_export_preview_draws_the_layers`).
- `CimApp::export_layers` snapshots a pane's shown layers and `layer_view` into an
  `export::LayerDraw` (`ExportPane.layers`), laying out on the UI thread the tag of
  every item the filter keeps (a class and a two-digit score make few); the plan
  then takes the font atlas holding their glyphs (`ExportPlan.layer_tex`).
- `ExportPlan::draw_layers`, after the resample and before the names: per
  pane, the frame it decoded (`raw_idx`, so a video follows the layer frame by
  frame), mapped image → view → cell as `compose` samples, inverted
  (`layer_cells`: a packed grid cell's `place − content`), clipped to the pane's
  cell; tessellated (`epaint::Tessellator`) and rasterised (`raster::layer`, over
  the pixels they reach, `raster::reach`) at the output's pixels per composition
  unit, so a 1.5-point line is as thick against the image as on screen; laid over
  the image premultiplied, opaque where drawn. 8 or 16 bits alike.
- Guarded by `headless::layers_export_where_the_view_draws_them` (edges at the
  view's own `rot_img_to_screen`, turned and flipped too; the next frame's box; a
  hidden class exports nothing).

## 19.3 Plugins

- **Data plugins (annotations, metadata)** — most needs are covered **without
  code**: a format is a yaml description (19.2), as portable as the binary.
  When code is needed: **WASM through `wasmi`** (pure Rust, no C toolchain, same
  spirit as `hayro-jpeg2000`): one `.wasm` runs unchanged on Windows and Linux,
  sandboxed — a crashing plugin doesn't take cim down. Python only later, as an
  external process speaking the same JSON protocol as the agent (19.4).
- **Plugin folder**: `plugins/<name>/plugin.json` beside the executable (name,
  API version, kind, entry); listed at startup, enabled one by one in Settings
  (persisted in the config).
- **Pixel plugins (new tones / LUT kinds)** — later, the heavy part: generalise
  the existing C ABI (`imageproc.rs`, `INTEGRATION_CPP.md`) with a
  `cim_plugin_info()` describing the operator. Costly because operators are a
  fixed set today (`imageproc::Op`, `ContrastMode::is_operator`, `--tone`,
  profiles, `op_params`).

## 19.4 The agent

Same layer, three steps:

1. **File + CLI** — the agent writes an annotation file and runs
   `cim seq.tif --layer a.csv --frame 12 --zoom …`; with the auto-reload
   watcher (§9, `watcher.rs`) cim re-reads the file when the agent rewrites it.
2. **Control channel** — a local named pipe / socket taking JSON messages:
   open media, go to a frame, set the view, add / remove items, **capture a
   still** (so the agent sees what it shows).
3. **MCP server** (`cim --mcp`, stdio) exposing that channel as tools.

**Where it runs** (decided with the user, Dec 2026). Several users share one server,
each with **one cim** — though a user may forget one is open, or an agent start
another, so an agent must find the cim already there. The agent works **in a container**
on that server, which holds cim, runs as the user's uid and gets the user's display;
the data it reads and writes is in the container, at paths the host doesn't have.

- **The agent drives a cim of its own, in its container** — the only one that can
  open its files. It shows on the user's display beside the user's own cim, and dies
  with the container (fine by the user). The host's cim and the container's never
  talk: neither could open the other's paths.
- **No TCP port.** A port is shared by every user of the machine: a fixed one
  collides, a random one can't be written in an MCP client's configuration, and any
  local user could reach it. Hence no MCP over HTTP served by cim.
- **One endpoint per user and machine, at a fixed name**, private by the system's
  permissions rather than a token: on Linux a Unix socket
  `$XDG_RUNTIME_DIR/cim/cim-<hostname>.sock` (else `/tmp/cim-<uid>/`, the folder
  0700); on Windows a named pipe `\\.\pipe\cim-<user>` with an access list for its
  owner alone (the default one is not relied on). A container has its own `/tmp` and
  its own host name, so its endpoint is apart from the host's even if `/tmp` were
  mounted in; two users never meet.
- **The endpoint is the lock; only an agent reuses a cim.** A cim launched by hand
  always opens a new one and never changes the one there (user, Dec 2026): started
  while the endpoint answers, it runs **without the channel**, said on its status
  line. A headless `--export` never takes it. An endpoint left by a crash (nothing
  answers) is removed and taken.
- **`cim --mcp` is a stdio bridge**, started by the MCP client (in the container),
  one per agent session: it connects to the endpoint — starting cim and waiting for
  it when none answers — and relays tools to messages. So an agent, or a second
  session, finds the cim already there rather than starting another.
- **Two sessions on one cim** keep their layers apart by name: the bridge gives each
  session's layers a name of its own, so one `set_layer` never replaces the other's.
- **Layers travel inline**: `set_layer` carries the JSON groups (§19.2.6 / 19.2.7),
  no file. Only `open` sends paths — the cim's own, as it runs where the agent does.
- **In the code** (8a): `channel::listen` in `CimApp::new` (never headless) keeps a
  `Server` (`CimApp.channel`, its `Drop` removes the socket file); `Taken` / `Failed`
  are a status-line note. A thread accepts, a thread per connection answers
  newline-delimited JSON (`{"op": …}` → `{"ok": …}`); `channel::request` is the
  client side. Guarded by `channel::tests` (lock, modes 0700 / 0600, a stale socket
  taken back, a linked folder refused).
- **The requests** (8b), answered on the UI thread by `CimApp::drain_channel`
  (`app/agent.rs`) through the app's own paths; one JSON object a line, each answer
  `{"ok": true, …}` or `{"ok": false, "error": …}` (protocol text, English, not
  localised):

  | `op` | Takes | Does / answers |
  |---|---|---|
  | `hello` | — | `version`, `pid` (answered by the channel thread) |
  | `state` | — | `panes` (index, name, `path` — absolute — or `token` + `first_file` / `last_file`, `kind` (`Media::kind_name`: a TIFF run is `concat`, one timeline of every file's pages, with `pages` per file so far, `Media::pages_known` — an agent once read its growing `frames` against `files` as a bug), `frames`, `frames_known` (`Media::at_end`), `discovering` (a bulk load or a header scan still finding the length), size, the shown frame's `dtype` / `channels` and `tone` (`mode`, `window`: the curve's ends, `linear`, `invert`), `layers` (`layers_state`, also `capture`'s: `handle`, `hidden`, `opacity`, `items`, `on_frame`, `shown`, and `skipped` / `errors` / `notes` when it didn't read whole)), `mode`, `current`, `frame`, `opening` (`pane_state`); `probes` (`probes_state`: every kept probe's number, name, kind, place, `hidden`, `selected` — an agent once knew of them only from a chat message); per pane also its own settings (the `PANE_FLAGS` table's effective values, `rotate`, `flip`, syncs, `region_tone`, the tone's `clip` / `curve` / `bits_off` / `palette`) and `decoded` (the shown frame resident: else no `dtype` nor `window`); `view` (`view_json`): zoom, centre, cols, control, timeline, A/B, playback, loop, stats region, tool, the layers' `Display`, DAI columns and filter, docks, and **`command`** (`view_snapshot`: `view_command_parts`, exact, plus the docks, without the media nor the flags that read a file) — the snapshot an agent restores with `set_view` |
  | `open` | `args` (a command line's media and view flags, `cli::parse_args`), `replace`, `confirm`, `discover` | a background open (`Preload.reply`), answered once its panes exist: `panes` (their indices), `errors` — told the agent, no popup. **Never queued behind the many-sequences confirmation** (no one is there to answer it; a queued one once wedged every later open): past `SEQ_WARN_LIMIT` it is refused, saying so, unless `confirm`. `discover` runs "Load offsets" once open |
  | `goto_frame` | `frame` | the command line's `--frame`, **answered once the seek lands** (`Agent.seeks`, `drive_seeks`): `frame` (reached), `asked`, `frames`, `frames_known`, `clamped` when they differ — an echo of the request let an agent reason from a frame not shown |
  | `playback` | `action` (`play` / `pause` / `step`), `by` (a step's frames, back when negative), `fps`, `loop` (`[lo, hi]`, `[lo, null]`, `null` clears) — each optional | sets `Playback` as the frame bar does; a step is `step_frames` (the Step buttons' walk through the loop window), answered once it lands (`Agent.steps`, `drive_seeks`). Answers `playing`, `frame`, `frames`, `fps`, `loop` |
  | `export` | `path` (`.png` / `.jpg`: the frame shown; `.tif`; `.mp4`), `frames` (`[from, to]` or `"all"`), `height`, `flags` (export flags only, `export_flag`) | `start_export` in the view's layout with these settings, the panel's (`Export` fields) and the saved ones (`config.export`, `header_parents`) put back once it has its plan; a stack or video must have its range known (`export_range_incomplete`: open with `discover`). A still answers at once; a stack or video once `export_tick` ends its run (`Agent.export`, `drive_export`), with the absolute `path` |
  | `close` | `pane` | `remove_media` |
  | (Compute panes) | `open` of `compute:KIND:A[,B]` | sources are indices over **every** pane (those open, then the open's own), not over the open's inputs (`commit_open`; a launch is the same, a replica's `mirror:K` stays over the inputs). `state` gives such a pane `compute` (`kind`, `token`, `sources`, `computed`, `working`, `status`) and, until `computed`, no `size` / `dtype` / `tone` (the form's placeholder is nobody's); a `capture` waits for a result on its way (`computing`, a sequence `filling`) |
  | `get_layer` | `name` or `handle`, `pane` | an agent's layer, or a layer file (no `doc` then); per pane holding it: the `doc`, `hidden`, `opacity`, and once read (`reading` false) its `items` (the whole document), `errors`, and for the shown `frame` the items on it (`on_frame`) and those drawn (`shown`: `Display::keeps` — hidden classes, min score — and none while hidden or faded out). An agent once read `items` staying put under `--layer-hide-class` as the filters doing nothing |
  | `set_view` | `args` (view flags only), `dry_run` (check them only: `would_apply`, nothing changes) | `apply_view_state`, as Import settings — **all or nothing**: refused, naming each `flag`, `value` and why, when a value doesn't read (`cli::parse_flag` notes it in `ViewState::rejected`, with the grammar from `cli::VIEW_FLAGS`) or doesn't fit what is open (`CimApp::check_view`: a pane / layer / DAI column index past the end, a per-pane list longer than the panes, a frame past the known end, an operator, preset or parameter the build lacks, a `--tone` whose operator isn't loaded unless the pane has it already, `--export`); `apply_view_state` would clamp or skip each silently, which an agent then believes applied. Answers `applied`, the flags read (`ViewState::given`) — and, when it names layer files (`ViewState::reads_layers`), **only once they are read** (`Agent.reads`, `drive_reads`), with each pane's `layers` and a `layers_warning` when one didn't read whole: a file's marks are skipped leniently, and an agent told only `applied` never heard of its dropped polygon (`Layer::notes`, the audit's words, kept by the reader when it skips one or a mark names a frame). `open` likewise. `open`'s flags are checked the same way once its panes exist: refused, none applies and the answer lists them (`rejected`); the media stay open. A malformed `compute:` token is an input that fails saying what it takes (`Input::Invalid`), not a file that doesn't decode |
  | `set_layer` | `name`, `doc` (a JSON document or group, §19.2.6 / 19.2.7; `null` removes), `pane` (else every media) | the layer `agent:<name>`, in place of the one so named (its place, eye and opacity kept); `hidden` / `opacity` set how it shows, and with no `doc` at all only they change (an agent's layer isn't in the view command, so `--layer-off N=K` / `--layer-opacity N=K=F` count layer **files** only, `lifecycle::layer_file`, as the command numbers them); `items`, and `outside`: the marks of which nothing shows on any pane named (wholly off the image, or an upright box all round it). **Refused, naming each mark** (`frames[2].annotations[0]`), when one can't be drawn: a file's reader skips those leniently, an agent's (`json::audit`, on the channel's thread) must not, or it reports marks cim never drew. Each refusal says **what to write instead** (`Audit::hints`, from `json::TYPES`: the one table of the types and what each takes, also `capabilities`' `layer_doc` and the tool's description), as an agent once guessed the schema in eight round trips. An annotation naming a frame itself (`FRAME_KEYS`: `frame`, `image_id`, `t`…) is refused too, pointing at `frames[].frame_index`: held and drawn on every frame, it looked like it worked. Other fields nothing reads come back in `ignored`, and `extents` gives where the first 20 marks lie (a `bbox` is **centre** and size: one given by its corner shows as shifted). With no document, a layer **file** too, by its `handle` (`named_layer`; the bridge sends what the agent typed): hidden, faded, or removed (`doc` null; `removed` says whether anything was), the file untouched |
  | `capabilities` | — | `version`, `tools` (`ffmpeg` / `ffprobe` run: `channel::tools_found`, asked once on the connection's thread, off the UI thread), `opens` (the extensions), layouts, tones (`ContrastMode::library_loaded`), palettes, `operators` (id, name, available, the library's presets, the user's, parameter keys), `compute` (kind, sources), `max_sequences`, `capture_height`, `capture_side`, `view_flags` (`cli::VIEW_FLAGS`: each flag and the value it takes), `layer_doc` (the annotation document: its shape, and every type with what it takes) |
  | `measure` | one of `region` (`[x, y, w, h]`, plain image pixels), `line` (`[x1, y1, x2, y2]`), `probe` (its number) — else the whole image; `pane` (else every one but a Surface); `frame` (else the one shown) or `frames` (`[from, to]` / `"all"`, one in `every`); `histogram` | the source samples' numbers (`app/agent_measure.rs`), so an agent needn't parse the files itself: per pane `mean`, `std`, `min`, `max`, `count` (`FrameData::zone_stats`, the Probe panel's own), and for one frame a line's `values`, a region's `histogram` (`ZoneAxis`), a lone pixel's channels; a series as columns, with `own_frames` where a pane's aren't the timeline's. The panes' sources are snapshotted as an export's (`export_input`) and decoded on a thread of its own, a frame still in memory taken from there (`Weak`, so nothing is held against the cache's budget): the view and the cache don't move. A zone probe is measured under each frame's orientation (`zone_at`), as the panel does. At most `MEASURE_ROWS` values; past `MEASURE_TIME` (45 s, within what an MCP client waits) it answers what it has and `next`, the frame to go on from |
  | `capture` | `height` (else the view's, its longest side at most 1568 — `CAPTURE_SIDE`; 64 to 4096), `region` (`[x, y, w, h]`, image pixels) or `probe` (its number: `probe_area` — a zone's rect, a line's bounds with a margin, a pixel's 64 px round it) | with a region, that crop of every pane shown (the export's `region`, 1:1 by default), the user's view untouched; a region off every image or a probe not there is refused, naming the probes;  the marks and tags drawn no smaller than on screen (`Export::mark_scale`, scaling `layer_shapes`);  `png` (base64), `width`, `height`, `frame`, and `shows` (`describe`, from the plan composed: `ExportPlan::media` maps its panes back to the app's): per pane drawn its `rect` in the picture, media, frame, `zoom` (picture pixels per image pixel), `image_rect` (unturned panes), rotation, flip, tone, layers with `on_frame` / `shown` — for an agent that can't see the PNG; the bridge sends it as the text beside the image |
  | `chat_wait` | — | the user's chat messages not yet handed over (`messages`: each `chat` id `cN`, `title`, `text` as the agent reads it), at once, else held until one is sent (25 s at most, then none) — for a harness (below) |
  | `chat_status` | `busy` | the harness says the agent is at work, or no longer (below); held 30 s, so repeated while it lasts |
  | `chat_reply` | `chat` (`cN`), `text` | the agent's answer, into that chat; `chat`, `title`, `shown` (the chat is in front of the user), or fails naming the chats there are |

- **Numbers as cim holds them**: every answer's `f32` values (coordinates, zooms)
  are written as the `f32`'s shortest decimal (`channel::tidy`: 9.1, not
  9.100000381469728); a capture's `image_rect` is rounded to a tenth, its `zoom` to
  a thousandth. **Tags never print over each other**: in `layer_shapes` a tag
  moves a whole tag height up or down off the tags and texts already placed
  (`free_rect`), and a text mark has no tag of its own — the view, the export and
  a capture alike.

- **The bridge** (8c, `src/mcp.rs`, `cim --mcp`): MCP's JSON-RPC, one message a line
  (`initialize` — with `instructions`, the plain-text rule among them — `ping`,
  `tools/list`, `tools/call`); the tools `state`, `capabilities`, `playback`, `export`, `open` (`media` + `flags`,
  `replace`, `confirm`, `discover`), `goto_frame`, `set_view` (`flags`), `set_layer`,
  `get_layer`, `close`, `reply` (19.4.1), `capture` (answered as an MCP **image**). A layer is named in
  an answer as `{handle, name, mine}` (`name_layers`: the agent's own name beside cim's
  `agent:NAME@TAG`), and addressed by either (`layer_name`); another session's may be
  read, not replaced. Each call connects to the endpoint; when nothing answers it
  starts this same executable, detached (its own process group, so it outlives the
  session), and waits up to `LAUNCH_WAIT` (10 s) for the channel, else the tool
  fails saying so. On Windows the bridge first makes its own stdin / stdout / stderr
  uninheritable (`keep_stdio_to_self`): a child gets every inheritable handle whatever
  its stdio is set to, so the cim it started held the MCP client's pipes open, and a
  client reading them to their end waited until the user closed that cim (seen
  trying the bridge, Dec 2026). Unix needs nothing: the child's 0–2 are replaced and
  Rust opens every other descriptor close-on-exec. A layer the agent names `marks` is `agent:marks@<tag>`, the tag
  `$CIM_AGENT` (stable across sessions) or the bridge's pid. Tool errors come back as
  `isError` results the agent reads. Guarded by `mcp::tests`. Registering it, e.g.:
  `claude mcp add cim -- cim --mcp`.
- **An agent's layer lives in memory** (`Pane.layer_inline`, by `agent:<name>`;
  `layers::is_inline`): the document is checked on the channel's thread
  (`layers::check_json`) and read by the layers' worker like a file
  (`layers::load`'s `inline`), so classes, the group split (`agent:<name>#group`),
  the Layers window and the export all work unchanged. Not watched, and left out of
  the view command (`--layer`, `--layer-off`): a replay has nothing to read.
- **`capture` is the export's composition** of the view (§10's parity rule: what the
  agent sees is what an export gives), the export panel's own mode, crop and height
  left as they were: the plan is built on the UI thread, composed and PNG-encoded on a
  thread of its own. It waits while an open, a layer read or a seek is still going, so
  a capture after `open` or `set_layer` shows them.
- Guarded by `channel::tests::the_app_answers_its_requests`,
  `layers::tests::an_agents_layer_reads_from_memory` and
  `headless::an_agent_drives_cim_over_the_channel`. The agent runs on Linux, but the channel works on Windows too (the user's
  own tests): the pure-Rust `interprocess` crate gives both kinds of endpoint, since
  Windows' named pipes are not in `std`.

### 19.4.1 The user's chats with the agent

MCP lets the agent call cim, never the reverse, so the user can't start a
conversation from cim through the bridge alone (decided with the user, Dec 2026,
after Claude Code's channels were set aside — the user drives cim from
**opencode**). cim keeps the chats; a **harness** of the agent's — an opencode
plugin, `harness/opencode/cim-chat.ts` — fetches the messages over the channel and
sends each into the agent's conversation as the user's own message.

- **The Agent panel** (`app/chat.rs`, `PanelKind::Agent`; its rail button, and
  **Ctrl+A** (`Action::ToggleAgent`), only while an agent is **connected**,
  `CimApp::agent_connected`: a harness listening, or the agent at work) shows the open chats as tabs: **General** (the view,
  always there), and one per **probe** or **annotation**, opened from its
  right-click menu (*Chat with the agent* — on a probe's menu wherever it opens; an
  annotation's right-click, off every probe, opens a menu of its own,
  `MenuOn::Annotation`, the item found as hovering finds it: `annotation_at`). A
  chat's tab closes, the chat is **kept for the run** — messages and draft — and
  the same right-click brings it back as it was, the item saying how many
  messages it holds. A probe removed takes its chat. Nothing is saved.
- **The first time an agent connects** in a run, a notice (`app/notice.rs`, §18) from under
  the toolbar offers the chat (`CimApp::announce_agent`). It goes as the panel opens, by
  whatever way, or the agent leaves; with the UI hidden it waits for it. Guarded by
  `headless::an_agent_connecting_is_announced_once`.
- **A message carries the view as sent** (decided with the user): frame, layout,
  selected pane and its zoom, and what the chat is about — a probe's place, an
  annotation's layer, pane, frame, class, shape and row — in image pixels. No
  capture: the agent takes one if it wants to look. The agent reads it as
  `[cim chat cN, about <title>] <words>` then the view and how to answer
  (`reply`, chat `cN`); the panel shows the words, and under them what was sent
  with them, or that it waits for the agent.
- **Delivery**: `chat_wait` hands over the queued messages, or is held (its
  `Reply` kept in `Chats::waiting`) until one is sent, 25 s at most; the panel
  says *listening* while one is held or was within 5 s. A message handed to a
  wait whose harness has just died is lost (the connection is only found closed
  on writing): marked sent, never seen.
- **Agent is working** (`Chats::working`), with a turning arc (`widgets::busy_mark`,
  ten steps a second: egui's spinner repaints every frame), over the message field:
  while the harness says so (`chat_status`, forgotten after `BUSY`, 30 s, should it
  die), or a message handed over waits for its answer (`THINKING`, 120 s, renewed by
  each request the agent makes) — ended by the answer or by a `busy: false`. cim
  can't see the agent think by itself: that needs the harness's word.
- **The agent's side**: the bridge's `reply` tool (`chat_reply`), its answers
  **SMS-style** (user, Dec 2026): one or two short sentences, the answer first, no
  preamble, lists or markdown — the panel is narrow and a long bubble buries the
  thread; anything longer goes in the agent's own conversation. Said where the
  agent reads it: `reply`'s description, the bridge's instructions, and each
  message's closing line; its other
  requests, while it answers a message, show in that chat as tool lines
  (`chat::tool_line`, the session's layer tag left out). An answer opens the
  panel, and the chat's tab, marked *new* unless it is the one shown.
- **The opencode plugin** (v2 server plugin API, `@opencode/plugin`): it learns
  the session from its own tool hook (`ctx.tool.hook("execute.after")`: the
  session whose agent last called a tool of the MCP server `cim`), then loops on
  `chat_wait` and `ctx.session.prompt({ sessionID, text })`, so each message shows
  in that conversation as the user's. It computes the endpoint as cim does
  (option `endpoint` to override). It follows that session's
  `session.execution.*` events (`ctx.event.subscribe`) and sends `chat_status` as
  each turn starts and ends, repeated every 10 s in between. Several sessions on one cim: the messages go to
  whichever plugin's wait is first — one agent at a time.
- Guarded by `chat::tests` and `headless::the_user_chats_with_the_agent_over_the_channel`.
  The plugin has no test here (no opencode in the tree); it was written from
  opencode's v2 plugin sources, not run.

Agent marks are simple shapes (arrows, crosses, circles), never glyphs — the UI
symbols policy (§18) is about cim's chrome; these are data. A `text` mark is drawn in
the UI fonts as they are (§19.2.7), so **the MCP's tool descriptions (phase 8) tell the
agent to keep to plain text** — no symbols, emoji or other scripts the fonts may lack —
instead of cim shipping fonts for them (user, Dec 2026).

**The JSON document (§19.2.6) is the agent's format too** (decided Dec 2026): what
an agent writes to a file (step 1) or sends over the channel (step 2) is an
annotation group — or a document — of that shape, read by the same
`layers::json` code, so one format serves the annotations, the algorithms' output
and the agent. Its geometries already cover zones (bbox, obbox, polygon), points
and labels; the agent's own marks extend `data.type` with cim-only types, read
the same way and ignored by other tools: `line` (a WKT `LINESTRING`: a distance,
a path), `arrow` (two points), `cross` (a point), `text` (a point and a string),
`circle` (a centre and a radius) — read since phase 7b (§19.2.7). A channel
message then names its target and carries groups, e.g. `{"op": "set_layer", "pane": 0, "layer": "agent", "group":
{…}}` — replacing that layer's items, an empty group clearing it.

## 19.5 One sequence, N annotation sets

Comparing **annotations** rather than images: the same sequence in N panes,
each with its own layer. Opening a file N times costs **N readers and N
caches** (decode pools keyed `(pane id, file)`, §5; frames held per `Media`), so
the copies are **replicas** instead (phase 6, done Dec 2026):

- **CLI**: `-r` / `--replicate [X]` (`cli::replicate`, after the parse): the
  **last** media input is shown in more panes, `Input::Mirror(K)` appended after
  the inputs. Without X, one pane per `--layer` given without `N=`, each such
  layer going to one of them in order (instead of to every media); with X, X panes
  in all, the layers going where they say. A replica is written back as a
  `mirror:K` positional token (K: its media pane's index), so the view command
  replays it.
- **A replica is a pane of its own** — view, tone, layers, name — with media of
  its own, opened again from the same input (`load_inputs`: a header and a first
  frame), whose length it discovers itself (header probes, no pixels).
  `Pane::mirror_of` is its media pane's id, wired in `commit_open`.
- **Pixels are decoded once.** `request` for a replica (`decode_owner`: its media
  pane open, at the same Scale) takes the frame from that pane — at once when it
  holds it, else from its decode, which `pump_decoder` hands to every replica
  within the length it knows (the same `Arc`). Only a frame its media pane can't
  decode yet (the replica ahead of it, unsynced) is decoded for the replica.
- **The cache budget counts a shared frame once** (`shared_bytes`, walked only past
  the budget); evicting a frame from the media pane evicts the replicas' copies
  too, but a replica showing it keeps it (then counted). A replica's own copy of a
  shared frame frees nothing.
- **Reload** reloads the group (`reload`: the media pane and its replicas;
  `reload_all` each once), so all show the new contents.
- The export decodes per pane, as for any pane (§10). Closing the media pane leaves
  its replicas decoding for themselves.
- Guarded by `cli::tests::replicate_spreads_the_layers_over_copies_of_the_last_media`
  and `headless::a_replica_shares_its_media_panes_frames`.

## 19.5.1 A list of media, a list of annotations: matched by order

A **very common use** (user, Dec 2026): the media are a `.txt` list file (§11:
one entry per line — an image, a sequence token or a folder — concatenated into
one pane), and an algorithm's detections come as a `.txt` too — the same shape
(confirmed by the user): one path per line, each a csv for the image or sequence of
that line. The detections'
names **need not match** the images', so the binding is **by position**: the
first entry of `input.txt` takes the annotations of the first entry of
`annotations.txt`, and so on — never by stem.

**Done** (Dec 2026):

- A layer path that is a list file (`cli::is_list`) and not itself a table
  of annotations (`read_csv` finds no columns) is a **layer list**
  (`layers::load_list`): one csv per line (`cli::list_lines`, the media lists' own
  line reader: relative to its folder, blanks and `#` skipped, quotes dropped),
  each read into an `layers::Entry` — by its frame column, else on every frame of
  the entry.
- The pane's list is re-read on the worker (`Job.media`, its token;
  `cli::list_entry_sizes`: how many of the pane's files each line gave — a folder
  or a token gives several, a video none) into `Layer.entry_files`, each entry's
  first file. A frame finds its file (`Media::file_index`), the entry holding it
  (`Layer::entry_of`), and its frame within the entry from the entry's first frame
  (`Media::file_start`) — `CimApp::layer_entry`; the export takes it per frame
  too. A pane not opened from a list counts each file as an entry (a folder's
  images, alphabetically).
- Line counts that differ are reported (the layer's errors, so the status line
  and the panel), the extra lines left without annotations — nothing is shifted.
  A line whose csv can't be read is an error and an empty entry, keeping the rank.
- The **Add csv…** dialog takes a `.txt` / `.lst` too.
- Guarded by `layers::tests::a_layer_list_binds_its_lines_by_rank` and
  `headless::a_layer_list_follows_the_media_list_by_rank` (two multi-page
  TIFFs listed, their detections listed under other names).

## 19.6 Roadmap

| Phase | Content | Status |
|---|---|---|
| 1 | Model, csv reader + yaml mapping, `--layer [N=]PATH` (file or folder), off-thread load, boxes / points / vectors drawn, class tags, hover tooltip, view-command round trip | **done** (Dec 2026) |
| 2 | Layers window: layers on/off, class filter, score threshold, vector scale; colour by class / object id | **done** (Dec 2026) |
| 3 | Export parity (draw the layer in `export.rs`, parity tests §16) | **done** (Dec 2026) |
| 4 | Auto-reload of layer files (watcher) | **done** (Dec 2026) |
| 5a | A `.txt` list of annotation csv matched **by order** to a `.txt` list of media (19.5.1) | **done** (Dec 2026) |
| 5b | Headerless formats (YOLO / MOT `.txt`: positional columns) | todo |
| 6 | Replicas: `-r` / `--replicate [X]`, frames decoded once (19.5) | **done** (Dec 2026) |
| 7a | JSON annotation documents: groups as layers, polygons (WKT), skeletons, labels (19.2.6) | **done** (Dec 2026) |
| 7b | Agent marks in the same JSON: `line`, `arrow`, `cross`, `text`, `circle` (19.2.7) | **done** (Dec 2026) |
| 8a | The endpoint (`channel.rs`): per user and host, private, the lock, a crashed cim's taken back; `hello` | **done** (Dec 2026) |
| 8b | The messages: `state`, `open`, `goto_frame`, `set_view`, `set_layer`, `capture` | **done** (Dec 2026) |
| 8c | `cim --mcp`: the stdio bridge, starting cim when none answers | **done** (Dec 2026) |
| 9 | Plugin folder + WASM data plugins | todo |
| 10 | Pixel plugins (generalised C ABI) | todo |
| — | Raster layer / instance masks; one "Layers" list with the overlay | set aside |
