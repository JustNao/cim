# cim — Plugins (§20) — design

> Part of the architecture reference split out of `AGENTS.md`. **Design only,
> nothing built yet** (Dec 2026); keep the Status column of §20.8 current as the
> phases land. "(user)" marks what the user decided; the rest is proposed.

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
- `plugin.json`: name, ABI version, kinds, extensions, library per OS. Startup and shell
  completion read only this; the library is loaded at its first use.
- Not loaded (missing dependency or symbol, wrong OS, ABI too new): skipped, the reason in
  Settings, where each plugin can be switched off.
- A crash **while loading** would close cim at every launch: the name is written to disk
  before the load and cleared after, and one found there at startup stays off until
  switched on again.
- Never unloaded (as the operators: function pointers live in running jobs).

## 20.2 The ABI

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

## 20.3 Formats

`Format::Plugin(id)`, after the built-in extensions; `LOADABLE_EXTS` / `VIDEO_EXTS` become
functions (`cli.rs`, `lifecycle.rs`, `agent.rs`). A plugin variant in `Media`, `DecodeReq`
and the decoder's `Reader`, with idle readers pooled as a TIFF's. Samples are
`FrameData`'s: u8 / u16 / f32, 1 / 3 / 4 channels.

## 20.4 Layers

For a **new type of information** (user), e.g. a dense vector map — not another reader of
boxes and points, which §19.2 covers.

- `open(path)`, `load(frame)` (cached by cim), `draw(data, view, options)`,
  `value_at(data, x, y)` (the tooltip), `options()` (shown in the Layers window).
- `draw` gets the visible area and the zoom and returns **shapes in image coordinates**
  (lines, arrows, polygons, an RGBA image), which cim paints. The export calls it too
  (`export::LayerDraw`), so parity (§10) holds. An RGBA image needs a blending step of its
  own there, and text is left out at first: the export lays it out ahead, on the UI thread.
- **`waits`**: the plugin says whether playback waits for its frame (user). If so the
  frame is committed with its layer (§7's lock-step); if not the image shows at once and
  the layer follows. Either way another frame's data is never drawn over the image, and
  the export always waits.

## 20.5 Measurements

A figure over the existing pixel, zone or line: the pixels in, named values and an optional
curve out. `measure::Metric` opens up from its four values; a worker of their own, so a
slow one doesn't hold the built-in ones. A new *geometry* belongs in cim.

## 20.6 DAI sources

For finding, reading and joining DAI in ways too particular for §9.1 (user): several files
for one media, joined by row or by a key (a time), of different lengths (50 Hz video, 25 Hz
data).

- Asked **before** the built-in lookup, on the DAI worker, with the media's files and those
  named with `--dai` (which must take several); it may decline, and the built-in one runs.
- It returns **one table, a row per frame**, which is `Binding::Rows` as it is: the window,
  graphs, filter, rotation and export need nothing new. The video's own DAI gives the rows,
  so a frame count not discovered yet doesn't matter.
- It may name a **time column** and its unit (§20.7).
- The join is in the SDK, so each plugin only says what to join: by index or key, a clock
  offset, a largest gap, and **a rule per column** — linear for a measure, *nearest* or
  *previous* for a flag, a counter or a text, and *angle* for a rotation (a linear mean
  across ±π points the wrong way). Nothing is extrapolated: outside the data, or in too
  long a gap, a cell is empty.
- An interpolated cell is **marked** and shown as such: cim shows values as they were
  recorded, and this one wasn't.

## 20.7 The timeline by time

In cim, not in a plugin: the timeline is one integer shared by every pane, read through
`tone::synced_index` by the view and the export alike. A DAI source only provides the times;
a plain csv's column could be picked as well.

Proposed: a position stays a **frame of a reference media** (the one with the most frames
per second, or picked), so the transport, the loop, the step and the command line keep
their meaning. Each other media shows its last frame at or before that time (*previous*; or
*nearest*), found by binary search in its times. A 25 Hz sequence then holds each frame for
two positions beside a 50 Hz one, where today it runs twice as fast and stops half-way.
The frame bar and the DAI graph show the time. A media without times follows by index.

Open: playback at the recorded rate, gaps included, or at the set fps; what a media shows
before its first frame (its first frame, or nothing).

## 20.8 Phases

| Phase | Content | Status |
|---|---|---|
| 1 | ABI, SDK, loader, Settings list, `cim --plugin-check DIR`; formats, one example | todo |
| 2 | Layers, a vector map as the example | todo |
| 3 | DAI sources and the SDK's join, an example joining two rates | todo |
| 4 | The timeline by time (no plugin needed) | todo |
| 5 | Measurements | todo |
| 6 | The skill (`.claude/skills/cim-plugin/`), from the examples, which CI builds | todo |
