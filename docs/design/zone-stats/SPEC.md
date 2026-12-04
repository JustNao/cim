# Zone statistics — redesign spec

Mockup: `mockup.html` in this folder (static HTML exported from the design canvas,
with a small script so the chips, the panel and the table rows are clickable in a
browser; `<x-dc>` / `<helmet>` / `<sc-if>` / `<sc-for>` are canvas markup and can be
ignored). Layout, sizes and colours are exact.

Read first: AGENTS.md §9 **Statistics region (right-drag)** (`stats_region`,
`region_overlay_for_pane`, `draw_region_hist`, `region_stats`, `show_stats`, the
`RegionEdit` size box with its Global / Local switch), §8 (pane selection, `current`).
Companion spec: `../histogram-lut/SPEC.md` — the histogram plot here is **the same
component** (see §3).

What stays as is: the right-drag selection, the image-space zone replicated across
panes, the edit handles, the W × H px box and its Global / Local (Image / Zone)
toggle. **Scaling the LUT to the zone stays on that toggle only — the statistics UI
never duplicates it.**

What goes: the per-pane "Stats" button and the per-pane stats panel (mini histogram
+ mean / std / n text) under each zone.

---

## 1. Per-pane chip (replaces the "Stats" button + per-pane panel)

- Under every pane's zone, left-aligned to the zone's bottom-left corner, hanging
  just below its bottom edge: a single-line chip
  `▬ μ 2473 ± 1053` — a short colour bar in **that media's colour** (§4), then mean
  ± std in monospace (11 px), integers for integer frames.
- Background `rgba(14,14,14,.82)`, 1 px border in the zone cyan at 45 % with no top
  border (it reads as attached to the zone), bottom corners rounded 3 px.
- It is a button: **click → opens the Zone statistics panel (§2) and selects that
  media** (same effect as clicking its table row, §2.3).
- Cost: reads the already cached `region_stats` only (no histogram), so it stays
  cheap with many panes. Drawn whether or not the panel is open.
- Hidden when the zone is too small to fit it under (fall back to nothing; the panel
  is still reachable from any other pane's chip).
- A pane whose frame does not cover the zone (size mismatch) or a mask pane: no chip.

## 2. Zone statistics panel (one window, closed by default)

A single floating window like Transformations (not per pane). **Closed by default**;
opened only by clicking any chip; closed by its ✕ (remember last position, not the
open state). Width ≈ 372 px.

Top to bottom:

1. **Title bar** "Zone statistics" + ✕ (same title-bar style as Transformations).
2. **Zone line** (muted monospace 11 px): `893 × 562 px at (412, 230) · frame 1`.
3. **Histogram** — collapsible header "Histogram" with the `Lin | Log` toggle, then
   the shared plot (§3) at ≈ 340 × 150, x labels at quarters under it.
4. **Table**:
   - Header row: *(swatch)*, `Media`, `μ`, `σ`, `Δμ`, `Δσ` — the Greek letters as
     is, **not** upper-cased (an uppercase label style turns them into Μ / Σ).
   - One row per visible, non-mask pane covering the zone, in pane order:
     colour swatch, media name (ellipsized), μ, σ, Δμ, Δσ (monospace, right-aligned).
   - `Δμ = μᵢ − μ_ref`, `Δσ = σᵢ − σ_ref`, signed (`+137`, `−82`, true minus sign);
     the reference row shows `—` in both and a small muted `ref` tag after its name.
   - **Clicking a row** = select that media in the player (`current`) **and** make
     it the reference. The reference row is highlighted (`#24364f`). The reference
     follows the selected pane: selecting a pane any other way also moves it.
   - Footer hint (muted 11 px): "Click a row to select that media and use it as the
     reference."

No Fit-LUT controls, no CSV button.

## 3. The histogram plot (shared component)

Reuse the plot built for the LUT editor (`../histogram-lut/SPEC.md` §1–§2, §4): same
background, grid (horizontal quarters + vertical quarters), axis labels, `Lin | Log`,
peak triangle, hover line. Generalise it to take **a list of series**
`(histogram, colour)`; the Transformations panel passes one grey series with fill,
this panel passes one per media. Differences here:

- **Lines only** — one 1.4 px polyline per media in its colour, **no fill** under it.
- One peak triangle per media, in its colour.
- No curve, no handles, no dimmed zones, no output ramp.
- X axis: the **union** of the zone extents of all listed media (min of mins → max of
  maxes); every media's histogram is binned over that same axis (e.g. 256 bins) so
  the lines are comparable. Y: each series normalised to its own peak (or shared
  max — pick one, document it).
- **Hover**: vertical hover line; find the series whose value at the cursor's x is
  **closest to the cursor's y**; draw a dot on that line and a tooltip next to it
  with that media's swatch, the x value and the count at that bin
  (`▬ 3527 · 4380 px`). Only that one series is reported — no per-media list,
  no % px.

Cost: these per-media zone histograms are computed **only while the panel is open**
(cache per pane keyed on `(frame, stats_gen, axis)`), so a closed panel adds nothing
per pane beyond the chip.

## 4. Media colours

A fixed palette assigned by pane index, stable while panes stay open, used by the
chip bar, the plot line, the peak triangle and the table swatch:

`#4ea1ff` blue, `#f0b429` amber, `#e070c0` magenta, `#7bd88f` green,
`#b48cff` violet, `#c8c8c8` light grey (then repeat).

Images are mostly monochrome, so colour in this UI always means "which media".
The zone's own cyan (`#3fd0e0`) is reserved for the zone outline and never used as a
media colour; the clipping orange of the LUT editor is avoided too.

## 5. Edge cases

| Case | Behaviour |
|---|---|
| Zone covers no pixel of a pane (size mismatch / outside) | No chip; row omitted (or greyed with `—`), no line. |
| Mask pane | Excluded (no chip, no row). |
| Constant zone (min = max) | μ shown, σ = 0; the line is a single spike; axis guard as in the histogram spec (never divide by zero). |
| Float frames with NaN / ±∞ | Excluded from stats and histogram; all non-finite → treated as "no pixels". |
| Only one pane | Table has one row, deltas `—`. |
| Reference pane closed | Reference falls back to the selected pane. |
| Zone cleared (plain right-click) | Chips disappear; panel closes. |

## 6. egui notes (eframe 0.29)

- Chip: `ui.put(rect, egui::Button::new(rich_text).fill(..).stroke(..))` or a painted
  frame + `ui.interact(rect, id, Sense::click())`, positioned from the zone's screen
  rect (same place the old "Stats" button was), drawn in `region_overlay_for_pane`.
- Panel: `egui::Window` with a stored open flag; plot via the shared painter
  function from the histogram spec (lines with `Shape::line`, peak with
  `convex_polygon`, dot with `circle_filled`, tooltip as a painted `Frame` or
  `show_tooltip_at_pointer`).
- Table: `Grid` (or a `vertical` of `horizontal` rows) where each row is one
  `ui.interact(row_rect, id, Sense::click())` with a highlighted `rect_filled` when
  it is the reference.
- Greek letters render with the default fonts; use `RichText` without any uppercase
  transformation for those headers.

## 7. Tests to add

- Closest-series pick: cursor exactly between two lines picks deterministically;
  NaN / empty series never picked.
- Deltas: reference row `—`; signs; integer formatting for integer frames.
- Union axis: binning identical for every series; constant zone doesn't panic.
- Chip click and row click both set `current` and the reference.
- Closed panel computes no per-media zone histograms.
- Update AGENTS.md §9 (Statistics region) for the chip, the panel and the removal of
  the per-pane stats panel / `show_stats`.
