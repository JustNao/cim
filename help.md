# cim — quick reference

Keys are the defaults; all are rebindable in **Settings → Keyboard shortcuts**. Hover a button to see its key.

## Keyboard

| Key | Action |
|---|---|
| Tab / G / U / B | Cycle views / Grid / Single / A-B |
| ← → | Previous / next media |
| 1 2 3 ' 5 | Select media 1–5 |
| D / F | Previous / next frame |
| Ctrl+D / Ctrl+F | Back / forward by **Step** |
| I / P | Loop start / end at this frame |
| Space | Play / pause |
| + / − / Ctrl+S | Zoom in / out / 100% |
| O / W | Open files / load all frames |
| R / Ctrl+R | Reload focused media / all media |
| T | Hide focused media |
| C | Add a compute pane |
| A | Hide all UI (fullscreen) |
| M | Show / hide the media's overlay |
| Ctrl+T | Magnifying glass |
| Ctrl+Shift+1 … 9 | Apply profile 1–9 to the focused media (1 = Basic) |
| H | Pan tool |
| K | Pin the pixel under the cursor |
| J / Z / Q / V / E / X | Probe / DAI / Media / Transformations / Export / Settings window |
| Ctrl+E | View command window |
| Ctrl+Shift+C | Copy the view command (reopens this view) |
| Ctrl+C | With the Pipette: copy each media's value (tab-separated) |
| Esc | Close the floating windows; with none open, remove the zone and the line |

## Mouse on a pane

| Gesture | Action |
|---|---|
| Wheel / Shift+wheel | Zoom about the cursor / faster |
| Ctrl+wheel / Ctrl+Shift+wheel | Step a frame / by **Step** |
| Alt+wheel | Pipette square size ±1 px |
| Left-drag | The tool's action: pan, draw the zone, or draw the line |
| Left-click | Focus the pane (target of keys and panels) |
| Ctrl+left-drag | Move the pane to another grid cell |
| Alt+left-drag | Rotate the pane |
| Right-drag | Draw the statistics zone |
| Right-click on the zone | Its menu: **LUT over this zone** (corner brackets while on), remove |
| Shift+right-drag | Draw the profile line (near an end: move it; near the middle: move the line) |
| Ctrl+right-click | Pin the pixel (like K) |
| Double-click the pane's name | Rename it |

- With Zone or Line picked, a click off them removes both.
- The tool rail hides on the left edge once unpinned (pin at its bottom).
- On a **Surface** pane: drag orbits, Shift+drag pans, double-click off the surface resets.

## Windows

| Gesture | Action |
|---|---|
| Move button (header) | Put the window in a grid cell / float it back |
| **Ctrl**+drag the title | Dock it on the right, top or bottom edge; the view previews the drop |
| Drop on an occupied side | Share it (before / after, by the half you drop on) |
| Drag the seam | Resize the side, or share it between two windows |
| **Ctrl**+drag a docked window | Lift it out: to another side, or release without Ctrl to float it |

- Without Ctrl, a docked window doesn't move: clicks and drags are its own.
- The left edge never docks (the tool rail's side).
- **DAI** and **Probe** are separate OS windows (can go on another monitor). They dock the same way.
- Where windows are docked is remembered across restarts.
- **Media** window: shows up to 10 media, then scrolls. Drag its bottom edge to change that; double-click the edge to go back.

## Graphs (Probe, DAI)

| Gesture | Action |
|---|---|
| Wheel | Zoom the x axis about the cursor |
| Wheel on a DAI curve's value labels | Zoom that curve's values |
| Drag | Pan |
| Right-drag / Shift+drag | Zoom to the selection |
| Click | Jump to that frame |
| Drag a ⠿ grip | Reorder curves (DAI) / rows (Media) |
| Drag a dashed line | Move a DAI filter limit |
| Reset graph | Show everything again |

## Probe window

- Every zone, line or pinned pixel drawn is a new numbered **probe**, listed at the top and tagged on the images. Click a row, a tag or the probe itself on an image to select it; double-click a row to rename it; its eye hides / shows it, its cross removes it. Right-click a probe (row, tag or shape): **Rename**, **Hide**, **Chat with the agent** (Agent window), **Remove**. **Delete** / **Backspace** / **Esc** removes the selected one and selects the last left, so pressing again removes the next. A new probe takes the smallest free number.
- **Frame**: every probe of the selected one's kind in this frame (pins' values, zones' histograms, lines' profiles). **Over time**: every probe in raw values. Both on one graph — pick the **Colour** (by media or by probe), and the **Statistic** over time. An outline on the image is drawn like its line.
- Legend (one row per media, the selected probe's numbers): click a media to hide / show its curves, **All** to show them all again.
- The Pipette pins the pixel clicked (a new probe); a pin stays on its image pixel on every frame.
- With Pan, drag a line (or near it) to move it; its length shows while the pointer is on it.
- With a plugin that measures: **Measurement** (Frame) shows its values in the legend, and its curve; over time, its values are listed beside the statistics.
- Legend: hover a row to pick out its curves. The Δ reference is the selected media.

## DAI window

- Click a column: preview it. **Ctrl+click** or double-click: pin it (table column and curve).
- **Filter** (right edge): a condition per pinned column; Play / Next / Prev stop only on frames that pass. The frame bar's **Filter** toggle switches it off without losing it.
- Text columns plot as categories; "nothing" values (`NONE`, `0`, `FALSE`…) at the bottom.
- **Time**: the column holding each frame's time, its unit, and an **Offset** in seconds added to it, to line two clocks up (see the frame bar).
- `~` before a value: a plugin worked it out from the rows around it, it wasn't recorded for this frame.

## Layers window

- Shapes drawn over the media — boxes, polygons, lines, points and their vectors, skeletons, image labels; annotations, an algorithm's output, an agent's marks — read from csv or JSON files (`--layer`, or a media's **+** in the window: **File…** / **Folder…**; a folder holds one csv per image, by name; a `.txt` list of csv goes with the media's `.txt` list line by line, in order, whatever the names). Hover an item on the image to see its whole row.
- Four sections, each folding by its title (Display and Opacity start folded). **Layers**: each media and its layers, each with its kind (hover: the items of each kind), its item count, an eye showing / hiding it and, on hover, a cross removing it. A click selects a layer.
- **Display**: **Colour** by class, object id or layer (each file its own colour: ground truth and predictions told apart on one image); **Min. score** hides low scores (items without a score stay; off while no layer has scores); **Tag**: what the label on each item shows — class, score, object id (where the files have one), and the files' own columns through **Column** (kept between sessions). Under them, the selected layer's kind: an outline's **Line width** (boxes, polygons, lines) or a **Point size** (points, skeletons), and a points layer's **Vector scale** — the same for every layer of that kind.
- **Opacity**: a slider per layer; **Reset** puts every layer back at full opacity.
- **Classes**: **Ontology** names the class ids, **Mapping** groups the classes (a csv each: id and name, or class and group; **Load…**); **By** picks Id, Name or Mapping (Id only where the files have a class column). Then the classes in the layers, by count or A-Z, with a filter: each class's eye shows / hides it on every media; **All** / **None** act on the classes listed.
- Hovering shows the item on top only, with its row (without the coordinates). **L** opens / closes the window.
- `-r` on the command line shows the last media once per layer (`cim seq.tif -r --layer gt.csv --layer pred.csv`: two panes, one layer each), or `-r 3` in three panes; the frames are decoded once.
- A JSON annotation document (annotation groups; boxes, oriented boxes, polygons, keypoints, skeletons, image labels) opens as one layer per group, `doc.json#group`; issues and time segments aren't drawn.
- A layer file rewritten on disk (an algorithm run again) is read again by itself.
- An export draws the layers shown, as on screen, on every exported frame.

## Agent window

- Opened by the rail's **Agent** button or **Ctrl+A**, both there only while an agent is connected; a popup under the toolbar says so the first time one connects. **Agent is working**, over the message field, shows while it thinks or acts. Write to the agent from cim: **General** is about the view; right-click a probe (its shape, tag or row) or an annotation on the image and choose **Chat with the agent** for a chat about it, a tab of its own.
- Each message goes with the view as it is when sent (frame, zoom, selected pane) and with what the chat is about (the probe's place, the annotation's layer, class and shape). The agent answers in the chat; what it does in cim meanwhile shows there as grey lines.
- **Enter** sends, **Shift+Enter** breaks the line. A tab's cross closes the chat but keeps it, draft included, until cim closes: the same right-click brings it back, saying how many messages it holds. Removing a probe removes its chat.
- The agent's harness must fetch the messages (with opencode: `harness/opencode`); until it does, they wait here.

## Frame bar

| Gesture | Action |
|---|---|
| Click / drag the track | Seek |
| Drag `[` or `]` | Set the loop range (Play and Export follow it) |

- **Time**: once two synced media have times, they line up by them, whatever their rates: the timeline counts the frames of the media with the highest rate (or the one picked beside), the others show their last frame at that time, or nothing before they start and after they end. Off: by frame number. A media's times come from its DAI (Time, in its window) or its file.
- **Recorded**, beside the fps slider: play at the pace the frames were recorded at.

## Tone curve (Transformations)

| Gesture | Action |
|---|---|
| Click the graph | Add a point (hold to drag it) |
| Drag a point | Move it (the ends only sideways) |
| Right-click a point | Remove it |

- Edited, the clip row shows **Manual**; **Reset** brings back the automatic curve.
- Settings save themselves a moment after a change.

## Plugins

- A plugin adds a file format, a layer, a way to find and join DAI, or a measurement. It is a folder, put in `~/.config/cim/plugins/` (Windows: `%APPDATA%\cim\cim\config\plugins\`) and found at the next start.
- **Settings** lists them, with a switch each, and says why one isn't loaded. A plugin runs inside cim: install only those you trust.

## Profiles (Settings)

- A profile saves the **Visualization** settings (not the overlay) that differ from **Basic**, what a media opens with.
- **Manager** (Settings > Profiles) opens the list beside Settings: **New profile** takes the focused media's settings, **Update from selected** replaces them.
- **Default**: the profile every media opens with. **Basic** is built in and can't be deleted.
- Deleting a profile moves the ones after it up a shortcut.
