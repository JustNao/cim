---
name: cim-plugin
description: Write a plugin for cim (Compare Images & Media) - a new image or video format, a new kind of layer drawn over the images, a source of auxiliary per-frame information (DAI) that finds or joins files, or a measurement of a pixel, a zone or a line. Use when someone wants cim to open, draw, join or measure something it doesn't know, without changing cim itself.
---

# Write a cim plugin

A plugin is a Rust library (`cdylib`) in a folder of its own, beside a `plugin.json`. cim
finds it at startup and loads it when first needed. It is built apart from cim and keeps
working when cim is updated. It depends on the small `cim-plugin` crate, never on cim.

## 1. Choose the kind

| The user wants | Trait | `plugin.json` | Example to copy |
|---|---|---|---|
| to open a file cim can't read | `Format` | `images` or `sequences` | `format-raw` |
| a new type of information over the images | `Layer` | `layers` | `layer-vectors` |
| per-frame values found, read or joined in a particular way | `Dai` | `"dai": true` | `dai-join` |
| a figure or a curve from a pixel, a zone or a line | `Measure` | `"measure": true` | `measure-sharpness` |

Check first that cim doesn't do it already: boxes, points and polygons from csv or JSON are
its own layers (`docs/arch/layers.md`); a csv or yaml beside the images is its own DAI
(`docs/arch/dai.md`). A plugin can't replace what cim reads: not tif, png, jpg, bmp, webp,
jp2, mp4, avi, nor layers in csv, json, txt, lst.

One library may provide several kinds: `export_plugin! { format: A, layer: B }`.

Then ask the user for **a real file** to try it on, and what its format is, if you have
neither. Don't guess a binary layout.

## 2. Start from the example

The examples are in `plugins/examples/` of cim's repository, each a crate. Copy one, then
change its names. In cim's repository a plugin goes in `plugins/<name>/`; it can also live
in a repository of its own.

```
my-plugin/
  Cargo.toml
  plugin.json
  src/lib.rs
```

`Cargo.toml`:

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
cim-plugin = { path = "../../crates/cim-plugin" }   # in cim's repository
# elsewhere: cim-plugin = { git = "https://github.com/JustNao/cim" }
```

`plugin.json` (`-` in the crate's name is `_` in the library's):

```json
{
  "name": "my-plugin",
  "version": "0.1.0",
  "description": "What it adds, in a line: Settings shows it",
  "abi": 1,
  "library": {
    "linux": "libmy_plugin.so",
    "macos": "libmy_plugin.dylib",
    "windows": "my_plugin.dll"
  },
  "sequences": ["xyz"]
}
```

- `images`: one image a file; a numbered run or a folder of them opens as one sequence.
- `sequences`: many frames a file; each file is a media of its own, as a video is.
- `layers`: the extensions of the files `--layer` or the Layers window opens.
- Extensions without the dot. What the library provides must be said here, or it isn't
  found.

## 3. Implement the trait

The traits are documented in `crates/cim-plugin/src/<kind>.rs`: read the one you implement.
`Err("why".into())`, or `?` on any error, reports a reason to the user. What each one needs
to know:

**`Format`**
- `open` reads the header only; `info` gives the frame count, **known at opening** (an upper
  bound when it must be estimated, `frame_info` then answering `None` past the end).
- `decode` fills a buffer cim made. Give the file's own values: `U8`, `U16` or `F32`, 1, 3 or
  4 channels, no scaling to 8 bits. cim's tone does the display.
- cim opens the file several times and decodes frames side by side. Set `serial` when
  frames are only readable in order.
- `times`, in nanoseconds, lets cim line it up with media recorded at another rate.

**`Layer`**
- `load` reads a frame's data once; `draw` is called again at each zoom, and by the export.
  Prepare in `load` what `draw` needs.
- Coordinates are the image's pixels, the first pixel's centre at `0.5, 0.5`. Widths, dot
  sizes and arrow heads are in screen points.
- **Draw what can be seen**: keep to `view.area`, and thin dense data out with `view.grid`
  (arrows) or `canvas.map` (a colour per sample). A million marks a frame is slow.
- Set `waits` when the layer must always be in step with its image: playback then waits.
- `OPTIONS` become controls in the Layers window.

**`Dai`**
- Asked for **every media opened**: decline (`Ok(None)`) on the files' names, before reading
  anything. cim then looks as it always does.
- Give **a row per frame**, from the media's first. Use `Join` to bring a table recorded at
  another rate onto it, by time (`by_key`) or by rank (`by_row`); give angles
  `Rule::Angle(360.0)`. It never extrapolates, and marks the values it worked out.
- Name the time column in `Table::time` when there is one.
- `request.named` holds what the user gave with `--dai`; it may be empty.

**`Measure`**
- `area.intensities()` is enough for most: one number a pixel, NaN outside a turned zone, for
  colour the same luminance as cim's own. For speed or per channel, read `area.samples`,
  where channel `c` of pixel `x, y` is at `y * area.stride + x * area.channels + c`, and skip
  what `area.contains(x, y)` says is outside.
- Give as many values as `info` names, NaN when there is nothing to say (too few pixels).
- It runs for every frame in memory on the *Over time* tab: keep it fast.

Rules for all:
- No global mutable state: cim calls from several threads.
- Never print to stdout; `cim_plugin::host()` has `log` (seen with `CIM_DEBUG=1`).
- A panic becomes an error, but undefined behaviour in `unsafe` or a stack overflow closes
  cim. Check sizes read from a file before allocating or indexing by them. Don't set
  `panic = "abort"`.
- **Names that are private to a company** (columns, paths, products) don't go in the
  source: read them with `host().setting("key")` / `settings("key")`, from cim's
  `proprietary.yaml`, under `plugins: <plugin's name>: key: value`. Say so in the plugin's
  header comment.

## 4. Build and check

```sh
cargo build --release
mkdir -p check && cp plugin.json target/release/libmy_plugin.so check/
cim --plugin-check check a-real-file.xyz
```

`--plugin-check DIR [FILE]...` tries the plugin without a window: `ok` and exit code 0, or
`FAILED:` and why. It also compares several threads at once with one, so state shared by
mistake shows. **Always give a file** for a format, a layer or a DAI source (for DAI: the
media, then any csv named with `--dai`); without one only the loading is tried. Then read
what it prints: that the sizes, values, times and counts are the ones the file really holds
is yours to verify, as is a time per frame that suits playback (a 25 fps sequence leaves
40 ms).

Also add `#[cfg(test)]` tests of the parsing, as the examples do.

## 5. Install

cim looks in `~/.config/cim/plugins/<name>/` (on Windows `%APPDATA%\cim\cim\config\plugins\<name>\`),
then in `plugins/<name>/` beside its executable. Settings lists what it found and why one
isn't loaded; `--plugin-check` works on the installed folder too.

**Never copy over an installed library**: a cim using it would crash. Copy it beside, then
rename it into place:

```sh
dir=~/.config/cim/plugins/my-plugin
mkdir -p "$dir"
cp target/release/libmy_plugin.so "$dir/new" && mv "$dir/new" "$dir/libmy_plugin.so"
cp plugin.json "$dir/"
```

On Windows a library in use can't be replaced: close cim first. Either way cim must be
started again to take the new one.

In cim's repository `build_utils/build.sh --plugins` builds every plugin of `plugins/` for
Linux and Windows.

## When it doesn't work

| What is seen | Why |
|---|---|
| "unknown format" | the extension isn't in `plugin.json`, or the plugin is off in Settings |
| "built for version N of the plugin interface" | `abi` in `plugin.json`, or a `cim-plugin` of another version |
| "the library has a …, which plugin.json must say" | the kind is exported but not listed |
| "kept off until switched on again" | it crashed cim while loading: fix it, then switch it on in Settings |
| a `GLIBC_…` not found | built on a newer system than it runs on: use `build_utils/build.sh` |
| cim closes while using it | undefined behaviour: look at `unsafe` and at sizes read from the file |
