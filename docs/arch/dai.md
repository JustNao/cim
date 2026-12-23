# cim — DAI — auxiliary per-image information (§9.1)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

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
- **Off the UI thread:** `DaiLoader` is given the pane's **paths** only; a
  `worker::KeyedWorker` **pool** (`KeyedWorker::pool`, `LOOKUPS_AT_ONCE` = 4 threads on one
  queue), so several media's lookups run at once — one thread made each wait for every
  lookup before it (a minute behind a 6000-file media) — and only the answer to a pane's
  latest request lands (`in_flight` says one is pending), requested by `add_pane` and
  `reload` (a re-listed folder may bring new files). A reload keeps the old DAI until the new
  one lands, so the rotation doesn't flick.
- **One lookup for the same files:** a pane asking while another's lookup runs over the same
  files, kind and named DAI — a replica (`-r`) asks right after its media pane — follows that
  lookup instead (`Workers::dai_follow`, follower → leader): `pump_dai` gives it the leader's
  partial reads and result, the same `Arc`, so every replica gets the rotation at the same
  moment. A follower whose leader ends without an answer (closed, asked anew) looks for itself
  (`a_replica_takes_its_media_panes_dai`).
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
  column, so a build without `proprietary.yaml` can still pick one. The frames' **time**
  column is named and picked alike, over the column list (`draw_dai_time`; `column_picker`
  is both buttons'), with its unit and the media's offset (§20.7). `Dai::rotation_deg` /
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
- **Named by hand** (`--dai [N=]PATH`, `Pane.dai_files`, kept across reloads): `load_file`
  binds that one file to the whole media — csv row `k` = frame `k` across all its files,
  a yaml for every frame — instead of the lookup by name; without `N=` it is every
  media's. A named **folder** (`load_in`'s `folder`) is the lookup by name, in that folder
  alone (`Rule::Beside`), over its files `named_dai` accepts — `proprietary.yaml`'s
  `dai.extensions` when listed (one cim doesn't know reads as a csv, else a yaml:
  `read_table`), else the DAI kinds (`a_named_folder_is_matched_by_name`).
  A named file that can't be read is reported, unlike the lookup's silence. The
  view command emits `--dai PATH` when every media shares it, else per pane.
  **Several** may be named for one media (repeat the flag; a pane's own replace those
  given for all), for a plugin to join (§20.6: asked before any of this); without one the first is read and a status
  note says the others aren't (`DaiDone::ignored`).
- **Directory:** `dai_dir` — the file's own folder, or `.` for a bare file name, whose
  parent is the *empty* path, which `read_dir` refuses (`cim seq.tif` from the file's own
  folder never found its DAI before this).
