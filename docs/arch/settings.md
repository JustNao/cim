# cim — Settings, profiles, proprietary names, localisation, help (§12)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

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
instance that had it on `Auto` comes back on the CPU) (`plugins_off` = the plugins switched off, §20.1; `language` = the UI locale, §12.1; `cpp_lib_dir` = the folder holding the proprietary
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
optional **`gpu_library`**), and the file extensions `--dai` and `--layer` complete to
(`dai.extensions`, `layers.extensions`: what Tab offers, and the only files a `--dai`
folder / a layer folder reads — `dai::named_dai`, `layers::is_layer_file`; a file named by
hand is read whatever its extension; an empty list keeps the DAI files / any file), and the
plugins' own settings (`plugins.<name>.<key>`, §20.2) — come
from a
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
