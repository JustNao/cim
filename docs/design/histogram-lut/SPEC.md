# Histogram & LUT editor — redesign spec

Mockup: `mockup.html` in this folder (open it in a browser; it is a static HTML
mock exported from the design canvas — layout, sizes and colours are exact, the
`<x-dc>` / `<helmet>` wrappers are canvas markup and can be ignored).
A PNG export may sit next to it.

Read first: AGENTS.md §7 (tone curve, `crate::curve::Curve`, `ToneOptions::curve`),
§9 (Transformations panel, `ensure_pane_histogram` + `draw_histogram`), §10
(`draw_export_preview_window` — the docking pattern reused here).

Scope: monochrome is the main case. Colour frames keep the same behaviour as today
(one curve applied to all channels); the histogram shows luminance.

---

## 1. Inline histogram (Transformations panel)

Replaces today's histogram block at the bottom of the panel. Same place, same width.

Top to bottom:

1. **Header row** — collapsible "Histogram" header. Right side:
   - `Lin | Log` segmented toggle (y-axis scale; log = `ln(1 + k·count)`), per pane,
     rides the Visualization sync like the rest of the tone state (or keep it a
     view-only setting — implementer's call, note it in AGENTS.md).
   - Reset button (↺) — same action as today's clip-row Reset back to automatic.
     Disabled when the curve is automatic.
   - Pop-out toggle (↗) — opens/closes the LUT editor (§2). Drawn **pressed**
     (accent fill) while the editor is open.
2. **Plot** (mock: 296 × 150 px at 1×):
   - Background `#1b1b1b`, faint horizontal gridlines at 25/50/75/100 % (`#2c2c2c`).
   - Histogram as a **filled area** (`rgba(214,214,214,0.20)`) plus a 1 px outline
     (`#d6d6d6`, ~85 % opacity). See §4 for how to fill it in egui.
   - **Dimmed zones** left of the first curve point and right of the last
     (`rgba(0,0,0,0.5)`), i.e. the values that clip to 0 / 255.
   - **Peak**: thin dashed amber vertical line (`#f0b429`, dash 2/3) with a small
     downward triangle at the top. Replaces today's thick yellow bar.
   - **Curve**: 1.6 px accent line (`#4ea1ff`), points as r = 4 circles (hollow,
     selected/hovered one filled). Editing behaviour unchanged: drag, left-click to
     add, right-click to remove (≥ 2 stay), ends pinned to 0 / 255, sublayer
     painting kept.
   - **Hover**: a faint vertical cursor line (white, 35 % opacity).
3. **Output ramp** (10 px tall, same width as plot, directly under it): for each
   x, the gray level the curve maps that input to. Shows the 8-bit result.
4. **X-axis labels** (monospace, 10 px, `#9a9a9a`): min, middle, max of the axis.
5. **Readout line** (monospace, 11 px, framed): `in <value> → out <level>` on the
   left, `<share> % px` (share of pixels in the hovered bin) on the right. When not
   hovering, show the last hovered value or leave it blank-but-sized (no layout jump).
6. **Stats chips** — 4 equal columns: Min, Peak (amber dot), Mean, Max. Small
   uppercase label over a monospace value. **Integers for integer frames** (the peak
   is the bin's value, not `1340.9766`); floats keep a sensible precision
   (e.g. 4 significant digits).
7. **Black / White row** — two `DragValue`s for the first and last curve points'
   *values* (their levels stay pinned 0 / 255), and a **Fit clip** button that
   re-seeds the curve ends from the current clip percentile.

When the curve is read-only (Share clip pane → Control's curve) or absent
(LUT_ALPHA / Boost / Details tones, masks): draw the histogram, hide the points,
draw the curve ghosted (or not at all for operator tones), disable rows 7 and the
Reset, and say why in one short line under the plot.

## 2. LUT editor window (docked like the Export preview)

A second window docked to the **Transformations panel's right edge, top-aligned**,
exactly like `draw_export_preview_window`: an `Area` positioned from the panel's
rect, same gap, same header style (small left title, no inner margin above the
content), hidden while the panel is collapsed, flips to the panel's left edge when
there is no room on the right. Opened/closed by the panel's pop-out toggle;
remember the open state in settings.

Contents (mock width 684 px):

1. **Header**: "LUT editor" + muted `u16 → u8` (source dtype → 8-bit), close ✕.
2. **Toolbar row**:
   - Preset segmented control: `Linear | Gamma | Log | Equalize | Manual`.
     All presets produce a `Curve` (piecewise linear): Gamma / Log are sampled into
     ~16–32 points between the current black and white; Equalize from the
     histogram's CDF (sampled likewise). Picking a preset writes `ToneOptions::curve`
     (so it is "manual" in the existing sense); editing any point flips the
     selection to Manual. Linear = `Curve::linear(lo, hi)`.
   - Right side: `X: Data | Clip | 0–65535` (x-axis range: frame extent / current
     clip window / full dtype range; float frames: hide the third option) and
     `Y: Lin | Log` (shared with the panel's toggle).
3. **Big plot** (mock 652 × 280): same drawing as §1 but larger; vertical gridlines
   at quarters; y-axis level labels 0 / 64 / 128 / 191 / 255 on the left; x labels at
   quarters below. Hover shows a crosshair (vertical + horizontal at the mapped
   level) and a tooltip: `in`, `out`, `% px`.
4. **Bottom row, left — Output · 8-bit histogram** (mock 392 × 104): the 256-bin
   histogram of the *displayed* result, computed by pushing every native bin through
   the curve (cheap; cache it keyed on the pane's `tone_sig`). Bins 0 and 255 drawn
   in orange (`#ff8a5c`) at full height when non-empty. Header right side:
   `clipped X % black · Y % white`. One short muted note under it explaining gaps
   (unused levels) and orange (clipped).
5. **Bottom row, right — Points table**: header "Points" + `+ Add` (inserts a point
   midway in the widest gap). One row per point: index, `In` (`DragValue`, clamped
   between neighbours), `Out` (`DragValue` 0–255; disabled for the pinned ends),
   remove ✕ (disabled when only 2 points). The selected point (last dragged/clicked
   on either plot) is highlighted in the table and filled on both plots. Footer hint:
   "Click the plot to add · right-click a point to remove".

Both plots edit the **same** curve live; no apply button.

## 3. Edge states (must never crash, NaN, or draw garbage)

Handle these explicitly in the histogram/axis code before any division:

| Case | Detection | Display |
|---|---|---|
| No data yet (frame not resident / stats pending) | histogram `None` | Empty plot frame with dashed inner border; stats show `—`; curve hidden. |
| Constant image | `min == max` | One centred bar; stats show the value and "1 value"; curve editing disabled (no range to map); render maps to 0 as today (`Curve::linear` already handles empty windows). |
| Huge spike (e.g. nodata 0) | one bin > ~50 % of pixels | Auto-switch the plot to Log for that pane (still overridable); flag the spike bin (orange tint). Optional "Ignore 0" checkbox that excludes 0 from stats/percentiles. |
| Few distinct values (labels/classes) | ≤ ~16 non-empty bins | Draw separate bars at their true values instead of the filled area. |
| 8-bit source | dtype u8 | Histogram 0–255; curve still editable (it is a real LUT) — just default to identity. |
| Floats with NaN / ±∞ | `!is_finite()` | Excluded from the histogram and extents; if no finite samples remain → "No data" state. |
| Curve wider than data | curve ends outside extent | Axis widens to the curve's ends (as today) — make sure the dimmed zones and ramp use the axis, not the data extent. |

All axis maps go through one helper `value_to_x(v, axis) -> f32` that returns the
left edge when `axis.max <= axis.min` (never divides by zero).

## 4. egui implementation notes (eframe 0.29, no new crates)

- Everything on the plots is custom painting (`ui.painter()` / `ui.allocate_painter`)
  plus `ui.interact(rect, id, Sense::click_and_drag())` for handles — no `egui_plot`.
- **Filled histogram:** `Shape::convex_polygon` only fills convex shapes — a
  histogram outline is not convex. Draw one `rect_filled` per bin, or build an
  `epaint::Mesh` (two triangles per bin column). Outline with `Shape::line`.
- **Output ramp:** egui has no gradient brush → an `epaint::Mesh` quad strip with
  per-vertex colours, one quad per curve segment (exact, since the curve is
  piecewise linear), plus flat black/white quads outside the ends.
- Dashed peak line: `Shape::dashed_line`. Peak triangle / point circles:
  `convex_polygon` / `circle_filled` + `circle_stroke`.
- Segmented toggles: `ui.selectable_value` in a tight `horizontal` with
  `item_spacing.x = 0`.
- Tooltip: `egui::show_tooltip_at_pointer` (or a small painted `Frame`).
- Stats chips: `Grid` / `columns(4)` with a `Frame` (fill, rounding) per cell.
- Numbers: plain spaces or none as thousands separators — the default fonts may
  lack U+2009 (thin space).
- Output histogram: map the native histogram through the curve's LUT into 256
  bins; cache per pane keyed on `tone_sig`.

## 5. Colours (dark theme, match current cim)

| Token | Value |
|---|---|
| plot background | `#1b1b1b` |
| grid | `#2c2c2c` |
| histogram fill / line | `rgba(214,214,214,.20)` / `#d6d6d6` |
| curve / accent | `#4ea1ff` (pressed-toggle fill `#24364f`, border `#2f5f9e`) |
| peak | `#f0b429` |
| clipped | `#ff8a5c` |
| dimmed zones | `rgba(0,0,0,.5)` |
| muted text | `#9a9a9a` |

Colour in the histogram always means UI (curve, peak, clipping), never image data.

## 6. Tests to add

- Axis helper: `min == max`, inverted, NaN extent → no panic, finite coordinates.
- Output histogram: identity curve on u8 ⇒ equals the input histogram; a curve with
  both ends inside the data ⇒ bins 0/255 hold exactly the clipped counts.
- Presets: Gamma/Log/Equalize produce monotonic curves with pinned ends.
- Editor table edits round-trip through `--curve`.
- Update AGENTS.md §9 for the new panel layout and the docked editor.
