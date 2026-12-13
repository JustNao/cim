# cim — mouse & modifier commands

## Tools (left edge)

- The tools are on the **left edge** of the window, pinned there at first. Unpin
  them (the pin at the bottom) and they hide, showing as soon as the mouse is on
  the left edge.
- The first three choose what a **left-drag** on an image does: **Pan**, draw the
  **statistics zone**, or draw the **profile line**. While one of the last two is
  chosen, the tab on the left edge is blue and shows its icon.
- With Zone or Line chosen, a **left-click** (not a drag) off the zone and the
  line removes them both.
- The **Pipette** (fourth) reads a pixel, or a square of pixels round it, in
  every media, and opens the **Probe** panel on it:
  - **Follow: Cursor** reads the pixels under the mouse, live. **Pinned** reads
    the statistics zone: a **left-click** pins the pixel clicked as the zone;
    a **left-drag** still pans the image. Since it is the zone, the chips and the
    Probe panel (its value over time: the **Over time** tab) read it.
  - **Centre** — type a position to pin it there.
  - **Size** — the side of the square, 1 to 64 px on the slider, any size typed
    in the field. **Alt + wheel** over an image changes it a pixel a notch.
  - **Ctrl+C** copies the centre and each media's value as tab-separated rows,
    for a spreadsheet.
- **K** (rebindable: _Pin the pixel under the cursor_) pins the pixel under the
  mouse whichever tool is chosen.
- The right-drag gestures below work whichever tool is chosen.
- **Escape** removes the statistics zone and the profile line.

## On an image pane

- **Left-drag** — pan the image (with the Pan tool). Panning follows the pane's own view, or the
  shared one when the pane is spatially synced.
- **Left-click** — focus that pane (it becomes the target of the keyboard
  shortcuts, of Single view, and of the Transformations panel).
- **Ctrl + left-drag** — reorder panes in Grid view: drag one pane onto
  another's cell to swap it into that slot.
- **Alt + left-drag** — rotate the pane about the image centre, following the
  cursor's angle, snapped to whole degrees.
- **Wheel** — zoom about the cursor.
- **Shift + wheel** — zoom about the cursor, roughly twice as fast.
- **Ctrl + wheel** — scrub the sequence one frame at a time (down = next frame,
  up = previous). It obeys the loop window and holds at an undiscovered
  frontier, like the next/previous-frame keys.
- **Ctrl + Shift + wheel** — scrub by the frame bar's **Step** value, whether
  Step is on or not.
- **Right-drag** — draw the **statistics region**. It is stored in image space,
  so the same rectangle and each pane's own stats appear on every pane; the
  panel shows a mini histogram plus mean / std / count. _Compute LUT from
  region_ then pins every pane's tone to it.
- **Right-click** (or a near-zero right-drag) — clear the statistics region.
- **Ctrl + right-click** — pin the pixel under the cursor as the pixel probe
  (as the **K** key does).
- **Shift + right-drag** — draw the **intensity-profile line**, which opens the
  Probe panel on it. Press near an endpoint to drag that end, near the middle
  to move the whole line, anywhere else to start a new one.

## Timeline scrubber (bottom bar)

- **Click / drag the track** — seek to that frame.
- **Drag a bracket** (`[` or `]`) — set the loop range; playback and _Use loop
  range_ in the Export panel follow it.

## Transformations histogram (tone curve)

- The line over the histogram is the **tone curve**: native value across,
  display level (0–255) up. By default it runs from 0 to 255 between the two
  clip points.
- **Drag a point** — move it. **Click** the graph — add a point there (keep
  holding to drag it). **Right-click a point** — remove it. The first point
  always maps to 0 and the last to 255: the ends only move sideways.
- Once edited, the clip row shows **Manual**; its **Reset** returns to the
  automatic curve.

## The Probe panel

- One window for one probe: **Pixel**, **Zone** or **Line** (picking one picks
  its tool on the rail, and picking a tool shows its kind). The rail's
  **Probe** button shows or hides it; a zone's chip opens it.
- **Frame** — this frame: each media's pixel value on one axis, the zone's
  histograms, or the line's profile. **Over time** — a statistic of the probe
  (Mean, Std, Min, Max) per frame, along the timeline. On a line, **Kymograph**
  shows every sample instead: frames across, the position along the line
  down, one band per media; hover a sample to see its place on the line.
- Opened by a new line, the panel closes again when the line is removed.
- The table under the graph has one row per media. Hover a row to pick out its
  line; click it to select that media (the reference for the Δ columns).

## Graphs (in the Probe panel)

- **Wheel** — zoom the x axis about the cursor. **Drag** — pan.
- **Right-drag** (or **Shift + drag**) — zoom to the part selected.
- **Whole axis** (top right of the graph) — show everything again.
- **Click** the Over time graph — jump to that frame.

## DAI graph

- The DAI window is a window of its own: drag it anywhere, even onto another
  monitor.
- **Wheel** over the curves or the frame axis — zoom the frames about the cursor.
- **Wheel** over a curve's value labels (left) — zoom that curve's values only.
- **Drag** — pan the frames. **Right-drag** or **Shift + drag** — zoom to a part.
- **Click** — jump to that frame. **Drag the ⠿ grip** — reorder the curves.
- **Reset graph** (top right) — every frame and every curve's values again.
- A text column is drawn as categories: its values in alphabetical order up
  the axis, the "nothing" ones (`NONE`, `0`, `FALSE`, `NON`…) at the bottom.

### DAI filter

- The button on the right edge unfolds the **filter**: a condition per selected
  column. **Play**, **Next** and **Prev** then stop only on the frames that pass
  them all.
- **Inside** keeps the values between two limits (leave one empty for "above" or
  "below"), **Outside** the values beyond them. A column of few values is
  filtered by picking them.
- **Drag a dashed line** on the graph — move that limit.
- The **Filter** toggle, also in the frame bar, switches it off and on without
  losing the conditions. Clicking a frame still goes to it, filtered out or not.

## Media manager

- **Drag the ⠿ handle** — reorder the media rows.

---

## Windows beside the panes

- Drag a window by its title with **Ctrl** held: the free edges of the view
  light up. Near one, the view shows what a drop there gives — the panes make
  room and the window's place opens — and releasing with Ctrl docks it on that
  side, full length. Dropped on a side that already holds windows, it shares
  it: before or after them, by the half you drop it on.
- Drag the seam between a side and the panes to make the side wider.
- The DAI and Probe windows, which can leave cim's window, dock the same way,
  but hold Ctrl **before** you start dragging them (once moving without Ctrl,
  they are moved by the system).
- A docked window moves only with **Ctrl** held: drag it out to another side,
  or let go of Ctrl before releasing to leave it floating there. Without Ctrl,
  clicks and drags on it are the window's own. Its move button floats it back
  where it was.
- Where windows are docked is remembered: after a restart, a window opens
  docked where you left it.

## Other things worth knowing

- **Ctrl+Shift+C** copies the _View command_ — a `cim …` line that reopens the
  current files at the current view — from anywhere in the app.
- Hovering a button shows its keyboard shortcut, read live from your bindings.
- Settings are **saved automatically** a moment after you stop editing;
  _Reset shortcuts_ puts the default keyboard shortcuts back (and only those).
