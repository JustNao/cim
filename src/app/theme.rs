//! The app's colours, in one place: the chrome's (bars, accent, text), the
//! marks that mean the same thing wherever they appear (a media's colour, the
//! zone's cyan, the line's amber, the playhead), and the plots' theme. A new
//! panel or widget takes its colours from here rather than restating one.

use eframe::egui::Color32;

/// Hairline that separates a floating chrome bar (pane header/footer, global
/// toolbar / frame bar) from the image it overlays.
pub(in crate::app) const CHROME_BORDER: Color32 = Color32::from_gray(50);

/// The single background gray shared by **every chrome bar**: the global toolbar
/// and frame bar (via `visuals.panel_fill`, set in `new`) and each pane's header
/// (unfocused) and footer. Change this one value to retint all bars at once.
pub(in crate::app) const BAR_FILL: Color32 = Color32::from_gray(30);

/// The single **accent** ("activated") colour, shared by everything that lights
/// up to mean active/selected: selectable toolbar buttons (via
/// `visuals.selection.bg_fill`, set in `new`), the focused pane header, the
/// Auto-reload toggle when on, the loaded-frame runs in the timeline scrubber,
/// and the export-crop fill. Change this one value to retint all of them.
pub(in crate::app) const ACCENT: Color32 = Color32::from_rgb(56, 104, 162);

/// Where a window held to dock would land (`side_dock`): the accent blue,
/// lightened and faded over the view (120, 165, 220 at a quarter,
/// premultiplied), outlined in the accent itself.
pub(in crate::app) const DOCK_SLOT_FILL: Color32 = Color32::from_rgba_premultiplied(30, 41, 55, 64);
pub(in crate::app) const DOCK_SLOT_BORDER: Color32 = ACCENT;

/// The **hover** fill shared by every button: egui's toolbar / frame-bar /
/// panel buttons (via `visuals.widgets.hovered`, set in `new`) and the
/// hand-painted per-pane header buttons (Reload / Auto-reload / Hide / Close).
/// `ACCENT` is the *activated* fill (a toggle that's on); this is the transient
/// on-hover one.
pub(in crate::app) const BUTTON_HOVER_FILL: Color32 = Color32::from_gray(70);

/// The four shared **text** tones, the foreground counterpart to `BAR_FILL` /
/// `ACCENT`. Wired into `visuals.widgets.*.fg_stroke` and `selection.stroke`
/// in `new`, so every egui label/button picks them up, and reused by the
/// hand-painted chrome (pane header/footer titles, per-pane buttons) so all
/// text shares one set. Change one value to retint that state everywhere.
///
/// `TEXT_DEFAULT` — plain readouts and labels (pane titles, footers, A/B tags).
/// `TEXT_BUTTON` — a button/label at rest. `TEXT_BUTTON_HOVER` — hovered or
/// pressed. `TEXT_BUTTON_ACTIVE` — a toggle that's on / a selected tab.
pub(in crate::app) const TEXT_DEFAULT: Color32 = Color32::from_gray(220);
pub(in crate::app) const TEXT_BUTTON: Color32 = TEXT_DEFAULT;
pub(in crate::app) const TEXT_BUTTON_HOVER: Color32 = Color32::from_gray(235);
pub(in crate::app) const TEXT_BUTTON_ACTIVE: Color32 = Color32::from_gray(230);

/// Every probe drawn on the image — the Pipette's pixel square, the zone and
/// its pins, the profile line — in one orange, so a probe reads as one.
pub(in crate::app) const PROBE_COL: Color32 = Color32::from_rgb(255, 191, 0);
/// Outline / accent colour for the statistics zone: the probes' orange.
pub(in crate::app) const REGION_COL: Color32 = PROBE_COL;
/// The cursor square's red.
pub(in crate::app) const CURSOR_RED: Color32 = Color32::from_rgb(235, 40, 40);

/// The colour that means "this media" wherever several are compared — the zone
/// chips, the Zone statistics plot and table, the Line profile — by pane index:
/// ten distinct colours, repeating from the 11th media on. Never the LUT
/// editor's clipping orange.
pub(in crate::app) const MEDIA_PALETTE: [Color32; 10] = [
    Color32::from_rgb(0x4e, 0xa1, 0xff), // blue
    Color32::from_rgb(0xf0, 0xb4, 0x29), // amber
    Color32::from_rgb(0xe0, 0x70, 0xc0), // magenta
    Color32::from_rgb(0x7b, 0xd8, 0x8f), // green
    Color32::from_rgb(0xb4, 0x8c, 0xff), // violet
    Color32::from_rgb(0xc8, 0xc8, 0xc8), // light grey
    Color32::from_rgb(0xf2, 0x5f, 0x5c), // red
    Color32::from_rgb(0xd4, 0xe1, 0x57), // lime
    Color32::from_rgb(0xc4, 0x9a, 0x6c), // tan
    Color32::from_rgb(0x5c, 0x6b, 0xd8), // indigo
];

/// Pane `i`'s media colour (see [`MEDIA_PALETTE`]).
pub(in crate::app) fn media_color(i: usize) -> Color32 {
    MEDIA_PALETTE[i % MEDIA_PALETTE.len()]
}

/// Layer items' colours (§19), by class — else object id —
/// ([`crate::layers::Item::colour_key`]): twelve, bright enough to read over
/// any image, kept apart from the probes' orange.
pub(in crate::app) const LAYER_PALETTE: [Color32; 12] = [
    Color32::from_rgb(0x00, 0xe5, 0xff), // cyan
    Color32::from_rgb(0xff, 0x40, 0x81), // pink
    Color32::from_rgb(0x76, 0xff, 0x03), // green
    Color32::from_rgb(0xff, 0xea, 0x00), // yellow
    Color32::from_rgb(0xd5, 0x00, 0xf9), // purple
    Color32::from_rgb(0x2f, 0x7d, 0xff), // blue
    Color32::from_rgb(0xff, 0x3d, 0x00), // red
    Color32::from_rgb(0x1d, 0xe9, 0xb6), // teal
    Color32::from_rgb(0xff, 0xff, 0xff), // white
    Color32::from_rgb(0xc6, 0xff, 0x00), // lime
    Color32::from_rgb(0x8c, 0x9e, 0xff), // periwinkle
    Color32::from_rgb(0xff, 0x80, 0xab), // rose
];

/// The colour of a layer item of colour key `key`.
pub(in crate::app) fn layer_color(key: u64) -> Color32 {
    LAYER_PALETTE[(key % LAYER_PALETTE.len() as u64) as usize]
}

/// Colour of the editable intensity-profile line (shift + right-drag) and its
/// endpoint handles — amber, matching the request.
pub(in crate::app) const LINE_COL: Color32 = PROBE_COL;

/// The current frame's marker on every graph over the timeline (the DAI graph,
/// Measure): one colour, so "where the playhead is" reads the same in each.
pub(in crate::app) const PLAYHEAD_COL: Color32 = Color32::from_rgb(240, 180, 60);

/// Colour of the marker echoing the Line-profile plot's hovered position back
/// onto the line itself — green, to read distinctly against the amber line.
pub(in crate::app) const LINE_HOVER_COL: Color32 = Color32::from_rgb(80, 230, 90);

/// A secondary text or tick: plot labels, captions, the Surface's axis words.
pub(in crate::app) const MUTED: Color32 = Color32::from_rgb(0x9a, 0x9a, 0x9a);

/// The amber of a warning note (an incomplete range, a cache too small).
pub(in crate::app) const WARN: Color32 = Color32::from_rgb(240, 180, 90);

/// A menu item that deletes something (a probe's Remove).
pub(in crate::app) const DANGER: Color32 = Color32::from_rgb(0xe6, 0x78, 0x78);

/// A plot's background and its grid lines (histograms, comparison plots).
pub(in crate::app) const PLOT_BG: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
pub(in crate::app) const PLOT_GRID: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2c);

/// A plot's painted tooltip.
pub(in crate::app) const TIP_BG: Color32 = Color32::from_rgb(0x11, 0x11, 0x11);
pub(in crate::app) const TIP_BORDER: Color32 = Color32::from_rgb(0x4a, 0x4a, 0x4a);
pub(in crate::app) const TIP_TEXT: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xe8);

/// The dim blue of a toggle that is **off** (`toggle.rs`). Something on — a
/// toggle, a pressed icon button, a rail button — is `ACCENT`.
pub(in crate::app) const TOGGLE_OFF_FILL: Color32 = Color32::from_rgb(0x24, 0x36, 0x4f);
pub(in crate::app) const TOGGLE_OFF_BORDER: Color32 = Color32::from_rgb(0x2f, 0x5f, 0x9e);

/// A selected row of a comparison table: the toggle's dim blue, lighter than
/// a full `ACCENT` row.
pub(in crate::app) const ROW_SELECTED_FILL: Color32 = TOGGLE_OFF_FILL;
/// A hovered row of a list that selects on a click (the Layers window's
/// layers).
pub(in crate::app) const ROW_HOVER_FILL: Color32 = Color32::from_gray(46);

/// A plot's x range being selected (right-drag, Shift + drag: `plot_zoom`).
pub(in crate::app) const SELECT_BAND: Color32 =
    Color32::from_rgba_unmultiplied_const(120, 160, 240, 40);

/// The frames passing the DAI filter, in its graph and table: green, so it never
/// reads as a range being selected.
pub(in crate::app) const PASS_TINT: Color32 =
    Color32::from_rgba_unmultiplied_const(110, 200, 140, 36);

/// Text saying something works or is ready (an agent listening, every
/// operator library found): green, always beside words saying so.
pub(in crate::app) const STATUS_OK: Color32 = Color32::from_rgb(120, 210, 120);

/// An agent's message in a chat (the Agent panel): a chip's grey, beside the
/// user's on the toggle's dim blue.
pub(in crate::app) const CHAT_AGENT_FILL: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
pub(in crate::app) const CHAT_AGENT_BORDER: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3a);
