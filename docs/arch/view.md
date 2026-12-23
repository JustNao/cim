# cim — View / sync model & timeline preview (§8)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 8. View / sync model

`ViewTransform` (`view.rs`): `{ zoom, center (image-space), needs_fit }` with `fit`,
`actual_size`, `img_to_screen`/`screen_to_img`, `image_rect`, `zoom_at`, `pan`; zoom
clamps to `[1e-4, 512]`. The toolbar shows the zoom as a **factor** (`fmt_zoom`: `x2`, `x1.5`,
`x0.8`, `x0.33` — two significant digits below 1) in a typeable field (`zoom_edit`; `parse_zoom` takes `x4`, `1/2`, `0.25`, `300%`),
applied about the view centre on Enter / focus loss; the button beside it is `x1` (actual size).
**Media opens at x1**: a view's pending placement (`needs_fit`, applied by `place_views` at
the top of `draw_central`, once every displayed pane's cell is known) lands per
`ViewTransform::place` — `Place::Actual` (zoom 1, centred) unless the **Fit** command
(ResetView) asked for a fit (`request_fit`), which is a one-off. So opening media, a new
Compute pane, and a reload or Scale change that resizes the media all land at x1; only Fit
fits. A view is placed against **every pane it is drawn in at once**
(`place_bounds_within`): the shared view takes the union of all displayed, spatially synced
panes' images — each by its turned outline (`turned_bounds`, the pane's rotation and DAI
angle) — in the part clear in all of their cells (`unobscured(cell, header)`, relative to
each cell's centre, intersected): clear of the toolbar, the pane header (not in A/B), the
**footer** and the frame bar. So a Fit shows each media whole, whatever its size or angle —
a fit sized to that room, x1 centred in it — with the centre offset so the images sit in it
while the view still maps through the whole cell
(`fit_shows_each_media_whole_clear_of_its_bars`).

Each `Pane` has its own `transform`/`frame` plus `sync_spatial`/`sync_temporal`
flags; `CimApp` holds `shared_view`/`shared_frame`. `view_ref/view_mut(i)` and
`frame_disp(i)` return the shared state when synced (a shorter sequence **holds on
its last frame**), else the pane's own. Toggling sync **off** snapshots the shared
state into the pane so it doesn't jump. (Transformations sync is §9.)

**The transport drives one timeline: the focused pane's, when that pane is
temporally unsynced** (`transport()` / `transport_own()` / `transport_frame()` /
`set_transport_frame()` / `transport_len()` / `transport_at_end()` /
`transport_seek()`). An unsynced pane's playhead is its own `Pane.frame`, which
`shared_frame` never moves — so without this the scrubber, the frame counter, the
step keys and playback all wrote `shared_frame` and the pane simply didn't move
while the timeline appeared to run (and playback separately bumped *every*
unsynced pane one step per tick, so they marched in lock-step anyway). Now
`transport()` is the focused pane when it is an unsynced sequence (or one still
discovering), else `loop_control()`; the frame bar reads that pane's length,
end-state, name, resident shading and playhead, and every manual step / scrub /
typed jump / playback commit writes through `set_transport_frame`. Only the driven
timeline moves: with an unsynced pane on the transport the synced panes hold on
`shared_frame` and the *other* unsynced panes stay parked where they were left; on
the shared timeline the unsynced panes hold. `playback_limit` returns the driven
pane's own length/end outright in the pane-own case (nothing else advances, so no
other frontier can hold it back), `prefetch_playback` targets only the panes that
actually advance, `ensure_lookahead` keeps the transport pane's frontier discovered
alongside `loop_control()`'s, and `stage_target`/`frame_at_timeline` apply the
playback prefetch to the driven pane(s) only. `pending_seek`/`drive_seek` stay a
**shared-timeline** mechanism: a pane-own seek clamps to the discovered frontier
instead of riding it. Export is unchanged — it still composes on the shared
timeline (`timeline_len`, `shared_frame`, per-pane `synced_index`).

**A position of the shared timeline isn't a frame of every media.** With times it counts the
frames of a reference, and the others show the one of that time, or nothing: §20.7. So
whatever turns one into the other goes through `timeline_frame` / `timeline_position`
(`frame_at_timeline` when clamped to what is known), and whatever shows a pane's frame asks
`shown_frame`, or `blank` first.

The **Control** pane (manager's **Control** selector) has two roles: it is the shared
**clip-bounds source** for any *Share clip* pane (§7) — so it may be **any** media — and,
when it's a sequence, it also **drives the loop**. Because a still can now be the Control,
the loop driver is *derived*: `loop_control()` = the Control pane when it's a sequence,
else the first sequence (a still Control supplies the shared bounds but can't drive the
loop). `timeline_len()` / `current_at_end()` and the frontier walks
(`ensure_lookahead`/`prefetch_playback`/`drive_seek`) all read `loop_control()`, while the
scrubber/transport show `transport()` — the same pane unless an unsynced one owns the
transport (below). `ensure_control` now only **clamps** `control` in range (it
no longer repoints onto a sequence). The Control pane is **separate from `current`** (the
focused pane for Single/keyboard/tint), so viewing a still doesn't hijack playback. Picking
a new Control drops the `loop_range` only when `loop_control()` actually changes.

**Scale to the Control (`Pane.scale`, manager's **Scale** toggle, left of Control —
plus one in the manager's "all" row that sets every non-Control pane at once;
`--scale` per pane).** For comparing a same-ratio image of another resolution: the pane's
media is shown **nearest-resampled to the Control's own size** (`FrameData::resample_nearest`
— whole samples copied, never blended, so every shown value is still a true source sample).
It is applied at the **data** level, like a JPEG 2000 reduced level: `Media::set_scale_to`
makes the media *be* that size to everything downstream (`size()` reports the target,
`native_size()` the own size) — view/sync, readout, stats, overlays, Compute inputs. A still
keeps its original in `Still.native` and resamples from it; a sequence stores the target in
`SeqCache.fit`, evicts its resident frames, and resamples in `SeqCache::insert` (so the
fast-scan jumps are covered too). Background decodes carry the target on the job
(`decoder::Job/Done.scale`) and are resampled **on the worker**; `pump_decoder` drops a frame
whose target no longer matches the pane's, rather than resampling a resample.
`CimApp::sync_scales` (each `tick`, after `ensure_control`) recomputes every pane's target
— `None` on the Control itself or when the sizes already match — so changing, reloading or
re-levelling the Control carries the scaled panes along; a changed pane drops its texture,
stats/histogram, overlay textures, adaptive regions and operator instances (and re-fits only
if spatially unsynced — a synced pane already shares the Control's image space). Export
wraps a scaled pane's source in `ExportSource::Scaled` (a scaled still's `Still` snapshot is
already resampled). A Compute recompute carries the target over to its new still so it
isn't treated as a Scale change.

Playback loops over a **window** `loop_bounds(len)` — a user sub-range (`loop_range`,
set by dragging the scrubber brackets; `None` = whole sequence). A full range with an
undiscovered end holds at the frontier rather than wrapping; a sub-range wraps/stops
immediately.

**The frontier playback holds at is the *slowest* one on screen** (`playback_limit`,
used by `advance_playback` **and** `prefetch_playback` so the two agree): the shared
timeline's length/end (`timeline_len` / `current_at_end`), lowered by any *other*
displayed, temporally-synced sequence that is **still discovering**. Otherwise a second
sequence opened next to an already-discovered one was left behind — the timeline ran at
the fast pane's pace while the new pane's frontier only crept forward as it decoded, and
`frame_disp` clamped it to its last discovered frame, so the panes drifted onto
*different* frames while appearing to play together. Only a **still-discovering** pane
holds it back: a genuinely shorter, fully-discovered sequence keeps holding on its last
frame as before, and an errored one (discovery stopped) never stalls playback. Nor does
a still-discovering one whose frontier **already reaches the timeline length**
(`limit_by_frontiers`): it covers every frame the timeline shows, and counting it (clearing
`at_end`) left a short Control unable to wrap — playback held on its last frame waiting
for the longer sequence's end, which the loop never needs. The pane
being waited on catches up by **probe**, not decode (`catching_up`, §4), and a
fast-scannable one usually needs no wait at all — the background offset scan (§4)
completes its length outright. **The manual next/previous-frame controls obey the same window**
(`apply_action(NextFrame/PrevFrame)` → `step_frames(stride, forward)` — and `NextStep` /
`PrevStep`, default Ctrl+F / Ctrl+D, by the Step value whether Step is on or not — shared by the keys,
the wheel scrub, and the frame-bar Prev/Next buttons via `ui.ctx()`), applied to the
**transport's** timeline (above): stepping inside `[lo, hi]` moves one **stride** (the
Step value while it is on, else one frame); a stride that would overshoot an edge stops on
it, and from the edge a sub-range wraps to the other edge, a full range wraps only once
the real end is known. **Steps queue:** each starts from `step_origin` — a pending seek's target when
there is one, else the playhead — so pressing Next `n` times moves `n` frames however
slowly they load; a step past the discovered frontier arms `pending_seek` there (on the
shared timeline — a pane's own playhead still holds at its frontier), which `drive_seek`
rides by header and lands, and the frame readout shows that target meanwhile. Shortcuts
fire **once per press** (`Chord::presses`, egui's `num_presses`), so presses queued behind
a slow frame aren't merged into one. `draw_scrubber` shades resident frames (contiguous runs merged), dims
outside the window, and draws the brackets. `advance_playback` accumulates
**wall-clock time** (`i.time` deltas via `Playback.last_tick` — **never
`stable_dt`**: egui substitutes a fixed `predicted_dt` of 1/60 s for the real
elapsed time on any frame woken by a *delayed* repaint request, i.e. every paced
`request_repaint_after` wake — which silently ran playback at a fraction of the
requested fps unless input events kept the dts real), steps at `fps` carrying the
overshoot into the next interval (capped at one step, so lateness doesn't compound
into a rate error but a stall can't burst), and advances **the transport's**
timeline only (see above). When more than one step is due in an update — the display
presents slower than `fps` asks (vsync at the monitor's refresh, a VNC server's update
rate) — it **jumps** that many frames in one commit (`steps_due`), so 150 fps on a
60 Hz screen plays the sequence at 150 frames/s, showing ~60 of them; only
`MAX_SKIP_SECS` (0.1 s) of backlog counts, so a real stall doesn't leap ahead, and a
render-gated step's backlog is already capped at one step, so a slow operator still
paces playback rather than being skipped over. The **`(N Hz)`** readout counts those skipped
steps too (`Playback.prefetch_steps`, weighted into `ShownRate`), so it reports the
rate the sequence actually plays at rather than the display's commit rate. With a
**fast-forward stride** (`fast_forward` > 1, §6) it steps by `fast_forward` frames
(clamped to the window end), skimming those in between; `prefetch_playback` strides to
match and `ensure_lookahead` probes (headers) rather than decoding the jumped-over
frontier frames, so playback skims a big sequence without reading every frame.
**Reverse** (`Playback::reverse`, the toggle right of Step) plays backward: each step goes
`stride` frames back, stopping on the window's start and wrapping (or stopping) from it.
Where a step lands is one definition, `input::Walk::land`, which `advance_playback` and the
frames prefetched / rendered ahead of it (`upcoming`) both call, so they agree in either
direction. Under a **DAI filter** (§9.1) `Walk::pass` holds the frames that pass: strides
count those only (`land_in`), and Next / Prev (`step_frames`) land through it too.
The frame bar reads, left to right: transport (Play's hover names the wheel scrub), loop
window (its `[` / `]` are buttons putting that end on the playhead — `loop_here`, also
`Action::LoopStartHere` / `LoopEndHere`, default `I` / `P`; the other end is kept unless
the playhead is past it, then it goes to the sequence's end; `[` with no end set leaves it
open — `loop_range`'s `hi == usize::MAX`, `loop_to_end` — so it follows the last frame as
it is discovered, `--loop LO,`), then `fps` slider (greyed while **Recorded** is on) · **Recorded**, **Time**, its reference and the time, each while there are times (§20.7) · **Step** toggle · its value · **Reverse** · Load all / Load
offset (the media's name is in its header, not here). On the right, **`(N Hz)`** — the rate new frames
actually reach the screen (`Playback.shown`, a `ShownRate` fed by each lock-step commit
over the last second; a re-render of the same frame doesn't count), against the `fps`
asked for — then the frame readout.

**Render-gated playback (`playback.prefetch`).** Playback does **not** bump `shared_frame`
directly. When the accumulator is due, `advance_playback` picks the next frame and parks
it in `playback.prefetch` (the candidate next shared frame), then stages the panes toward it;
`refresh_textures` advances `shared_frame` to it only on the commit — i.e. once **every**
on-screen pane has that frame ready. While a prefetch is in flight the accumulator **keeps
counting real time but is capped**: the gate's own latency doesn't stretch the frame interval
(the next frame is due `step` after this one *fired*, not after it committed), yet a slow
proprietary operator still **paces** playback instead of the frame counter racing ahead of
the image. The cap is **one step when the step in flight had to wait** for its frame
(`playback.waited`) — at most one frame fires the moment a long gate lands, never a burst —
and otherwise **one presented frame plus one step**: `present_secs`, the time between updates
whose frame didn't wait (an EMA; waiting updates don't feed it, and the monitor's
refresh interval — `ViewportInfo::monitor_refresh_rate`, when known — seeds it and
floors it), plus the carry. That
distinction matters since a step is in flight nearly always (below): a flat one-step cap
meant one frame per update, so asking for more fps than the screen shows could never skip
and every late update lost time — 120 fps on a 60 Hz screen played at ~45–55 Hz, unsteadily
(`a_rate_above_the_update_rate_skips_frames`). `playback.prefetch` is cleared (playback step abandoned) by
pause, any manual next/prev/seek, and length clamping; when an unsynced pane owns the
transport the commit lands on **its** `frame` instead of `shared_frame`, staged the
same way.

**A commit starts the next step in the same update** (`refresh_textures` →
`stage_and_commit`, then `advance_playback` again and a stage-only pass). `advance_playback`
runs *before* the staging, so on its own the frame after a commit was only picked an update
later: an off-thread render then cost two updates per frame, and since each update waits for
the display's refresh, playback ran at half the refresh rate (~30–40 Hz on a 60 Hz screen
asking for 60) whatever the render cost. The stage-only pass never commits — that update
paints the frame just committed — and when it staged everything synchronously it asks for a
repaint, since no worker will. `off_thread_playback_steps_every_update` pins it.

**Switching media in Single view waits for its texture** (`focus_media` →
`pending_current`). Only displayed panes are staged, so a pane brought back into Single
view still holds the texture of whatever frame it last showed; with an off-thread render
(a C++ operator) that stale frame was drawn until the new one landed — a visible jump back
and forth. `refresh_textures` stages the pending pane beside `current` and makes it
`current` with the lock-step commit (the same update for a synchronous render). One that
can't stage (unfitted, catching up) switches at once.

### 8.1 Timeline hover preview (`app/preview.rs`, `thumbs.rs`)

Hovering the frame bar's scrubber shows a thumbnail of the frame under the cursor plus
its index, floating above the bar. On by default (`Config.timeline_preview`).

**Which frame, and with what tone.** The pane is `preview_pane()` — the **focused** pane
(`current`), since that is the media whose visualization options the preview honours,
falling back to `transport()` when `current` is a **still** (it doesn't track the
scrubber, so its frame wouldn't move as the cursor did — an unsynced sequence now does,
since the transport drives its own playhead). The frame is
`frame_at_timeline` of the hovered index — `frame_disp`'s rule, except that the
transport-owning pane tracks the hovered index directly (its playhead *is* the
timeline). The tone is
the pane's live one (`tone_bounds`'s inputs — clip percentile, Share clip, `tone_region`),
**except** when the frame would run the proprietary operators: those are heavy,
dimension-keyed C++ instances owned by the pane's render thread, and a thumbnail is not
worth a second set, so the preview substitutes plain **Linear at the default clip** and
says so under the image. That is a genuinely different tone, hence the salt in
`preview_key` — filing both under the pane's `tone_sig` would show one as the other.

**Where the work runs.** A dedicated `thumbs::ThumbPool` worker, *not* the `RenderPool`:
that pool is one worker per pane capped at one job each, and its results **gate the
lock-step commit** (§7), so a preview queued there would sit behind the pane's own renders
and could stall the timeline. Being operator-free, a preview has no reason to be pinned to
the pane's thread either. The job carries a `thumbs::Window` rather than a resolved
`(lo, hi)`: a frame the user has never displayed has no memoized bounds, so computing them
is a whole-image percentile scan (§7.3) that must not land on the UI thread mid-sweep —
only the Share-clip case (the Control's *shown* frame, already memoized) resolves up front.
The render is the same `render_lut`/`render_cmap` over `Region::whole(size, step)` with
`step` from `thumbs::step_for` (longest side ≤ `THUMB_PX`, 240), so a preview is a
*decimation of the pane's own render*, pinned by `a_thumbnail_is_the_decimated_pane_render`.
Finished thumbnails go in `ThumbCache`, a plain 128-entry capacity LRU (~29 MiB worst
case), dropped per pane on close/reload like `regions`.

**The cold-frame policy** is the whole design problem: a resident frame costs one decimated
render, but a non-resident one costs a real read (~150 ms/page on a shared mount, §15) and
the cursor crosses hundreds of frames on its way anywhere. Four rules bound it:

1. **Dwell** (`PREVIEW_DWELL`, 200 ms) — a cold frame is fetched only once the cursor has
   *rested* on it. A resident frame previews with no delay at all, so sweeping the loaded
   span (which the scrubber already shades) stays free. `drive_preview` requests its own
   `request_repaint_after` for the remaining dwell, since a resting cursor wakes nothing.
2. **One decode in flight**, superseded rather than cancelled — the decode pool has no
   cancellation — so a stale request simply stops being waited on.
3. **The ordinary decode path** (`request`/`inflight`/`SeqCache`), so a previewed frame is
   resident afterwards (hover-then-click is instant) and evicts under the same LRU. No
   second decode path to keep in step with the first.
4. **Resident-only while playing, and always for video.** Playback owns the decode pool
   (`prefetch_playback`) and a preview competing with it would slow the thing that gates
   the commit; a `VideoReader` is worse, since a non-sequential index kills and respawns
   its ffmpeg child (§3) and would throw away the streaming position playback depends on.

**Split across the frame** so neither half hitches the paint: `draw_scrubber` only *records*
`Preview.hover`, `drive_preview` (from `tick`, on the previous frame's record) decides what
to fetch and render, and `draw_preview` paints whatever the cache holds — in an
`Order::Foreground` `Area` after the frame bar, so it floats over the images instead of
being clipped to the bar. `tick` clears `hover` after reading it, so it is `None` whenever
the pointer is off the track or the bar isn't drawn at all (the `line_hover` idiom). A
preview one frame behind the cursor is invisible next to the dwell.

**Nothing about the box may move while the cursor sweeps** — three separate causes of
flicker, all fixed together:
- **One shape.** The box is laid out from the **plate** (`preview_plate` =
  `thumbs::thumb_size` of the pane's *current* frame — the shape its thumbnails come out
  at), reserved whether or not this thumbnail has landed. A fixed placeholder resized the
  box on every landing; a landed thumbnail of a *different* shape (a mixed-size sequence)
  is now **fitted inside** the plate (`fit_in`) rather than resizing it.
- **Placed by its measured height** (`Preview.box_h`, remembered from the last paint, with
  the plate-derived estimate as a floor) and kept `PREVIEW_GAP` above the track. Laying it
  out from an estimate left the box overlapping the scrubber's top edge whenever it was
  taller than assumed (e.g. the extra `preview.linear` note), which took the pointer's
  hover off the track → preview dropped → box shrank → hover back: a blink loop.
- **A forgiving hover.** The track is 26 px tall and the cursor slides *along* it, so
  `draw_scrubber` also accepts a pointer within `PREVIEW_SLACK` of the rect (and only when
  `layer_id_at` says nothing else is over it) — for the preview record only, never for
  seeking. Exact hit-testing blinked the preview off on the smallest vertical drift, and
  on any frame where `hover_pos` briefly went `None`.
