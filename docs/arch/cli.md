# cim — CLI & entry (§11)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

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

- `-h/--help`, `-V/--version`: both show `env!("CIM_VERSION")`, the build's version (§1).
- `--mcp` (`mcp::run`, §19.4): the agent's MCP server on stdio, a bridge to this
  user's running cim; it never opens a window itself and exits when stdin closes.
  `cli::parse_args` reads an agent's `open` / `set_view` arguments as a launch does.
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
  PATH; repeatable, for one media too, §9.1), `-r` / `--replicate [X]` (the last media in one pane per `--layer` without `N=`, each its own, or in X panes; replicas written back as `mirror:K` tokens, §19.5), `--layer [N=]PATH` (repeatable: one layer —
  a csv, a folder of per-image csv, or a `.txt` / `.lst` list of csv bound by rank to
  the lines of the media's own list, §19.5.1 — for pane N, or without `N=` for every media, in
  order; the view command emits the layers every media shares first without `N=`, then
  each pane's own; §19), `--layer-off N=K`, `--layer-hide-class NAME`,
  `--layer-min-score F`, `--layer-vector-scale F`, `--layer-size KIND=F`,
  `--layer-opacity N=K=F`, `--layer-option PLUGIN:KEY=F` (§20.4), `--layer-colour class|object|layer`,
  `--layer-ontology PATH`, `--layer-mapping PATH`, `--layer-classes id|name|group` (the
  Layers window's state, §19.2.2, §19.2.4), `--loop LO,HI`, `--op-params N=OP:KEY=v/v,KEY=v` (repeatable: pane `N`'s operator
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
  `--sync-time 1|0|auto` (the timeline by time, §20.7; `auto` is written while it is on by
  itself, so that `--frame` and `--loop` are read as its positions), `--time-ref N`,
  `--time-column [N=]NAME[:UNIT]` (`cli::TimeColumn`; `:UNIT` alone for the default column),
  `--time-offset [N=]SECONDS`, `--recorded-timing 1|0`,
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
  readline split `N=PATH` at the `=`); `--complete-file <word>` lists every file,
  literally, for `--layer`, `--layer-ontology` and `--layer-mapping` (same `N=` rule).
  `proprietary.yaml`'s `layers.extensions` / `dai.extensions` narrow `--complete-file` /
  `--complete-dai` to those extensions (§12.2).
  A word typed into a run's number (`img_585` beside `img_5850`…`img_5859`) gets that
  run's files, not its token: with several candidates the shell puts their common
  start in the word's place, and a token's start (`img_%04u`) would drop the typed
  digits (`cli::tests::digits_typed_into_a_run_are_kept`); `--completions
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
  [tif,tiff,png,jpg,jpeg,bmp,webp,jp2,j2k,j2c,jpc]` + `VIDEO_EXTS`, with the plugins' extensions after them
  (`media::image_exts` / `video_exts`), is shared by the dialog and the filter.
