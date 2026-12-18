# cim — Rendering pipeline (§7, 7.1–7.4)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 7. Rendering pipeline (native samples → texture)

**Staged, lock-step textures.** `app/decode.rs::refresh_textures(ctx)` (run once per
update, after state settles, just before drawing) brings **every on-screen pane**
(`displayed_indices`) up to date and flips them to their new frame **together**. For
each pane it computes a `stage_target` (the frame to show — the shared frame, or the
in-flight playback prefetch, or the pane's own when unsynced) and calls `stage`, which
renders that frame among the pane's **staged** textures (`PaneTex.staged`) *without
disturbing the shown `front`* — synchronously for a cheap frame (render **only when stale**:
a texture of the same **`TexKey`** — frame, tone signature, step — on screen or staged is
reused, including one `render_ahead` rendered earlier, §7.4), or off-thread for a heavy one
(staged via `pump_render`). Only when **all** shown panes report ready does the commit loop
move each pane's staged texture of exactly that key to `front` (the spent front goes back
among the staged, stamped with the update it left the screen, `CachedTex::retired`; later
renders write into its handle rather than allocating — `PaneTex::spare` hands out only a
texture nothing wants, as of this update *or* the last, **and off screen for
`TEXTURE_REUSE_AFTER` (3) updates**, oldest first, else the caller allocates; `trim` keeps the
most recently retired `SPARE_TEXTURES` (3, within `SPARE_BYTES` = 64 MiB per pane) as that
rotation). **Why the age rule:** a driver that queues frames ahead — or a VNC server reading
the last one back — may still be drawing from a texture shown a frame ago, and a write into it
then *waits* for that. Measured: paint ~12 ms after an update that uploaded barely 2 MiB,
~4 ms after one that uploaded nothing. Freeing a texture still in use is deferred by the
driver, so allocating fresh never stalls. **And the write updates the storage in place**
(`decode::write_texture`, also used by the region cache): a same-size write goes to egui as a
*partial* update at the origin, which egui_glow uploads with `glTexSubImage2D`, where `set`
would make it `glTexImage2D` — discarding and reallocating the storage on every write, which
still cost ~10 ms a paint for a steady 2.3 MiB after the age rule
(`a_same_size_write_updates_the_texture_in_place`). `pane_texture(idx)` (read by drawing) returns
the committed `front`, falling back to a staged one only before the first commit so a pane
isn't blank while its siblings load. **No spinner:** a pane holds
its last committed frame until the group flips. The single-pane render pipeline: bounds →
`render_lut(lo, hi, Region::whole(size, step), lut, &mut pixels)` — rendered straight
into egui's `Color32` (`RgbaSink`), no conversion pass → texture `set`/`load`.

**Display-resolution staging (minified panes).** The synchronous LUT render is done at a
**nearest-decimation** `step` (`Region::whole`) so a minified pane doesn't render, copy
and upload far more pixels than the screen can show — the dominant CPU cost when several
sequences play in a grid over VNC / software GL, where the texture upload is a plain memcpy.
`stage_step` picks `step` from the pane's **physical** scale `zoom × pixels_per_point`
(so OS DPI and the UI-scale zoom count): `1` (full resolution) for any physical scale ≥ 1,
rising to 2, 3, … as the pane shrinks further. Because the whole ≥1× range **and its
neighbourhood** (down to 0.5× at `ppp = 1`) stay at `step 1`, **crossing 1× never changes
what's on screen** — the same full-resolution texture is reused. Decimation only *drops*
whole samples (never blends), so each texel is still a true source value and the
pixel-accuracy invariant holds; the value-under-cursor readout reads native `FrameData`, not
the texture, so it is unaffected. `step` is part of the texture identity
(`CachedTex.step`, alongside `(shown, sig)`) so a zoom change that alters it re-renders and
re-commits. `want_step` forces `step 1` for a **heavy** proprietary-operator pane —
decimating an operator's input would change its output and thrash the size-keyed instances —
so those (and overlays, and the export path) always render full-resolution. (**Adaptive
rendering** deliberately relaxes the operator rule — see §7.1.)

**Zoom is not the only floor: the texture must fit the backend.** A texture side is capped
by the driver (`GL_MAX_TEXTURE_SIZE`, reported by egui as `InputState::max_texture_side` —
**16384** on the software GL a VNC session runs on, and it is *not* a number this app sets).
`want_step` therefore also takes `texture_fit_step` = `ceil(max(w,h) / max_side)`, so an
image wider than the limit is decimated however far it is zoomed in. Without it a 25000²
satellite tile at `zoom ≥ 1` asked egui for a 25000² texture and `egui_glow`'s upload
`assert!` **took the process down** — and it did so on *load*, since a pane's view starts at
`zoom 1.0` with `needs_fit`, and the fit is applied in `draw_pane`, i.e. *after*
`refresh_textures`. So `refresh_textures` now **skips a pane whose view hasn't been fitted
yet** (requesting a repaint, since an idle app asks for none): every displayed pane is drawn
and therefore fitted, so it costs one frame and stages at the fitted zoom instead of
full-resolution.

Two consequences worth stating. The pane is then **magnified from a decimated texture** at
1:1 — every texel is still a true sample (§7's rule holds, and the readout reads
`FrameData`), but you are no longer seeing *every* sample; that is inherent to holding a
whole image in one texture, and the fix for it is region-of-interest staging — which is
exactly what the **Adaptive rendering** mode (on by default) does (§7.1). And such a render is
still large in absolute terms (a 25000² image at `step 2` is a 12500² texture), so it
goes **off-thread** like any other big render — the `bulk` gate counts output texels and
no longer demands `step == 1`.

Where it *can't* decimate — a heavy operator pane, which must stay at `step 1` — `stage`
refuses the upload and reports it on the pane via **`Pane.tex_error`**, drawn by
`draw_pane_error` like a decode error. It is deliberately **not** `Pane.error`: `stage`
recomputes it ahead of its early-outs every frame, so it clears itself as soon as the pane
can be drawn again (zoomed out, operators switched off), whereas `error` latches until a
fresh frame decodes. `upload_tex` and `prepare_overlay` are guarded too — an overlay is
never decimated (it must line up 1:1 with the base image), so one past the limit is simply
not drawn, the same silent skip as a size mismatch.

*Commit gotcha:* the commit flips a pane **only to the staged texture of exactly the target
key** — the staged set also holds the spent previous frame and frames rendered ahead, and
flipping to any of those (an idle repaint swapping the old texture back, or a frame rendered
under a tone since changed) would make the image jump.

### 7.1 Adaptive rendering (viewport regions) — `app/roi.rs`

The **Adaptive rendering** setting (`Config.adaptive_render`, **on by default**; off
restores the classic whole-image path byte for byte) is the region-of-interest staging §7 promises. Its
target is **frame rate while playing a zoomed-in sequence**: the classic path re-renders and
re-uploads the whole image every frame even when a few percent is on screen, and for the
sizes this tool compares (~1000–4000 px) that is the frame-rate ceiling. Two layers per pane:

- **Base**: the whole-image `PaneTex` texture, capped at **`BASE_MAX` (256)** while the
  region path is active. It is deliberately tiny because it is **fully occluded** — a region
  always spans at least the visible rect, and `visible_span` uses the *rotated* AABB, so even
  a turned pane is covered. Its remaining jobs are the pane's geometry/identity (`disp_size`,
  `CachedTex`) and the letterbox around an edge-clamped image. It re-renders every frame of a
  playing sequence, which is why the cap is aggressive: at 512 an invisible base was still 43%
  of a 1000² pane's budget, enough to keep the mode below its own engagement threshold.
- **Region**: one view-centred sub-rect at the zoom band's step, painted over the base
  (`paint_region`, between base and overlay).

**Engagement is a cost comparison, not a sharpness test.** `roi_plan` is the single
predicate, planned **once per pane per update** in `refresh_textures` and handed to everything
downstream — the base's `want_step`, `stage_region`, and the commit's step check — so they
cannot disagree about whether a pane is adaptive (a capped base with no region over it is
exactly the "permanently blurry pane" failure). It weighs `region + base` texels against
`decimated_size(size, stage_step)` — what the classic path would render — and engages only at
`MIN_GAIN` (2×) or better. The arithmetic is the pure `roi::gain`, which the activation test
calls directly rather than re-deriving. **Playing is the target case, not an exclusion**: it
only shortens the pan runway (`COVER_PLAYING`). This is what lets it cover the whole target range (the earlier
`roi_step < texture_fit_step` rule was arithmetically dead for any image ≤ 2048 px, i.e. half
of it) while guaranteeing the mode can never cost more than the path it replaces. Zoomed out,
the region approaches the whole image, the ratio collapses and the pane returns to classic.
It also declines a region larger than the backend accepts — with the commit now waiting on
regions, that would stall a pane rather than merely look blurry.

**Geometry** (pure, unit-tested): coordinates in output-texel space at `step`
(`decode::decimated_size`, i.e. `media::Region::whole`'s sizing).
Dims = `COVER` × the rotation-aware visible span (`COVER_PAUSED` 2 for interactive pan
runway; **`COVER_PLAYING` 1** — runway is worthless when every frame needs a new region
anyway; an **operator pane always takes `COVER_PLAYING`**, since its output depends on the
whole input and a region that doubled on pause visibly shifted LUT_ALPHA's tone) plus `2 * QUANTUM`, rounded up to **`QUANTUM` (128)**-texel multiples, clamped to the
image. The `2 * QUANTUM` allowance is not optional: snapping the origin down displaces the
region centre by up to `QUANTUM`, so covering the viewport needs that margin on *each* side —
one `QUANTUM` left the far edge landing at the view centre, blurring half the pane
(`region_covers_the_viewport`). `QUANTUM` also sets the floor region (384², vs 768² at 256).
Origin snaps down to the grid and *slides* inside the image at the edges (dims never shrink).
Pan velocity (`PanVel`) only **biases the origin**, clamped by `bias_limit` so the unbiased
viewport stays covered even if the estimate freezes between paced repaints.

**The centre is `roi::view_center`, not `view.center`.** A pane rotates about the *image*
centre's screen position, so on a rotated pane panned away from that centre the view centre is
**not** what the middle of the cell shows — it is displaced by `2·sin(θ/2)` times the distance
from the image centre, and the displacement *turns with the angle*. Centring the region on
`view.center` therefore left patches of a rotated pane on the blurry base, wandering as the
image was turned (`rotated_pane_centres_on_what_it_shows`). `view_center` is
`canvas::unrotate_screen_to_img` of the cell's midpoint — literally the inverse of the
`paint_rotated_about` that draws the region — so the two cannot drift.

**Staging rides the lock-step commit.** `stage_region` is called from `refresh_textures`
beside `stage`, so a pane is ready only when **both** layers are, and the group flips them
together: `Pane::region_want` → `region_show` mirrors staged → `front`. This is required,
not decorative — with a 256-capped base, a region one frame late would flash a heavily
blurred frame mid-playback, and a comparison tool must not flicker between sharp and blurry.
Pacing playback on the work it takes is what decode and the heavy operators already do. A
non-adaptive pane, or one whose frame isn't decoded (already reported by `stage`), reports
ready with no region.

**An operator region waits for a drag to pause** (`render_region`, not while playing): a
pan sets `CimApp::panned_at`, and until the view has held still `PAN_SETTLE` (0.12 s) no
operator region job starts — the pane keeps its last region over its base, and a repaint is
asked for when the wait ends. With no pan runway (`COVER_PLAYING`) each region was stale
before it landed, and the jobs took the cores a software GL draws with: the drag stuttered
while no stage of the Debug table grew (Present / Frame interval show it).

**Rendering** routes like `stage`: operators (whose instances belong to the pane's worker) and
any output ≥ `ASYNC_RENDER_PIXELS` go off-thread as a `RenderJob` carrying the region; a
small plain region renders inline. The job is filed in `Workers` (`render`, `Flown::Region`)
with the **`RegionKey`** it will land under, so `land_region` files the result straight from
that record instead of reconstructing the key by inverting the job's geometry. For what the
pane shows next there is **one region job per pane** whatever its key (`next_busy`) —
during playback the key changes every frame, so a key-only guard never deduped and jobs
piled up in the worker queue behind the pane's base render; the regions of frames rendered
ahead (§7.4) are queued besides, bounded by the depth.

**Cache**: `RegionCache` on `CimApp` — the `SeqCache` idiom (`BTreeSet<(tick, key)>` LRU +
byte accounting over `CimApp.clock`), 256 MiB of texture bytes. Keys carry the **pane id**, and
every insert first `retire_stale`s that pane's entries for a *different frame or tone*, handing
one back to recycle its texture handle — only one unused for `TEXTURE_REUSE_AFTER` updates
(its tick), for the same driver-stall reason as the base textures (§7); a more recent one is
retired all the same and a texture allocated. That single rule covers both regimes: paused, the
frame and tone hold still so a pane's regions at other origins accumulate and *are* the pan-back
cache; playing, each frame supersedes the last, so the cache stays small.
**Do not "recycle the LRU entry" instead** — that let each pane's insert evict the *previous
pane's* region, so a multi-pane grid held one entry total, every pane missed every frame and,
since regions gate the commit, playback stopped dead (`insert_retires_only_the_pane_s_own_stale_regions`).
`load_cpp_libs` clears the cache (library availability isn't in `tone_sig`); `CIM_DEBUG` reports
resident bytes.

**A live region is never dropped.** Both `retire_stale` and `enforce` take the keys the panes
are showing **or about to show** (`live_regions` = `region_show` + `region_want`) and skip them — the rule `SeqCache::lru_evictable` already follows
for the shown frame. Staging runs ahead of the commit, so between an async region landing for
frame N+1 and the group flipping to it, `region_show` still points at frame N's; retiring that
out from under the painter dropped the pane to its bare `BASE_MAX` base for a frame, which read
as flickering between low and high resolution in the band where regions are large enough to
render off-thread (`a_region_being_shown_is_never_dropped`). For the same reason `paint_region`
does **not** check the setting: `region_show` is written only by the commit, alongside the base
it belongs to, so it stays correct across a toggle and the commit that installs the
full-resolution base is the one that clears it. Protecting `region_want` too costs nothing and
stops a staged region being evicted while the group waits on a slower pane, only to be asked
for again next update. Closing or reloading a pane calls `RegionCache::forget_pane`:
`retire_stale` only ever fires on that pane's *own next insert*, so without it a dead pane's
regions would sit in the budget until the LRU got round to them.

**Nothing may stall the commit.** Regions gating it means any pane that cannot produce one has
to stand aside rather than freeze the timeline: an errored / `tex_error` pane, a pane whose
frame isn't resident, and a plan whose region would exceed the backend limit all report ready
with no region. A synchronous region render reports ready in the same update (it is already in
the cache). A pane's in-flight records are dropped on close and reload
(`Workers::forget_pane`), or a stranded one would block its regions — and so the timeline —
forever; a result whose record is gone (`Workers::land` → `None`) is discarded.

**Operators take reduced input — by design.** The ops `step 1` rule is dropped in adaptive
mode: the base renders from the pow2-decimated image (`roi::base_step` with `ops` — which also
fixes the huge-image ops `tex_error` case, previously undisplayable), and the region path feeds
them the cropped, decimated visible region (one `PaneOps::render_display`, taking a
`media::Region`). `base_step` is the **single** definition of the base's size — `want_step`
renders at it and `gain` weighs it — so the mode can't cost itself something different from
what it charges. The whole decision is the pure `decode::base_texture_step`, which `want_step`
is a thin wrapper over. Note the asymmetry in it: a **plain** pane takes the capped base only
while `roi_plan` engages, and an **operator** pane takes it either while `roi_plan` engages
**or** when full resolution wouldn't fit the backend at all (`texture_fit_step > 1`) — the
latter being the only reason the arm exists, since at `step 1` `stage` refuses that upload
outright and the pane shows `tex_error`. It used to key on the *setting* alone, region or not,
which meant any ordinary-sized operator pane — 3000x4096, nowhere near the 16384 limit — dropped
to a 188x256 base magnified over the whole cell the moment the zoom fell below the engagement
point, playing or paused, while the identical pane on Linear was perfect
(`an_operator_pane_without_a_region_renders_full_resolution`). An operator pane whose plan
declines now renders classically, exactly as with the setting off; only a huge one still sits on
a bare `BASE_MAX` base, where a displayable pane beats an undisplayable one. So
LUT_ALPHA's
auto-contrast becomes **view-dependent**, and the **export — still whole-image ops — differs**
from the adaptive display; both are accepted and the Settings hover says so. `PaneOps` keeps a
per-size instance LRU (`INSTANCES_PER_OP` = 3) so base/region size alternation can't thrash
the heavy C++ `create`/`destroy`.

**Painting**: `region_of(idx)` hands back the committed region's texture and the **image-space**
rect it covers; `paint_region` maps that through the view and rotates it about the **whole
image's** screen pivot (`paint_rotated_about` — its own centre would tear it off the base).
Tone bounds are the **pane's**, never region-local, so a region is byte-identical to the
matching crop of a full render (`region_render_matches_full_subrect`).

**Anything that draws a pane's texture must composite the region too.** The export label
preview drew `pane_texture(idx)` alone, so the moment adaptive engaged it showed the
`BASE_MAX`-capped base — a preview that turned pixelated at an ordinary zoom for an export that
is not pixelated at all (export renders whole-image at full resolution). It now overlays
`region_of` through the same image-space fit (`img_to_preview`), each drawn at its true place
and clipped to the cell — so the region sits on the base exactly as on the canvas.

`render_into` (`media/render.rs`): **U8/U16** build a value-keyed **LUT** (≤ 64 Ki)
then table-look-up per pixel; **F32** maps arithmetically. Mono replicates grey
across R/G/B; alpha = 255. The LUT is a reusable **`ToneLut`** (keyed on
`(lo, hi, mask, entries)` — and a parallel RGB table for Colormap), so a fixed-tone
playback run **reuses one table across frames** instead of rebuilding 64 Ki entries
each frame (the dominant per-frame CPU on a large integer image). Each pane owns its
`ToneLut`: the synchronous stage (`PaneTex.lut`), the render worker (`renderer::Worker`),
and export (`ExportPane`) each reuse one; a small **output** skips the table and maps
arithmetically (bit-identically — see above). `render_into` is a convenience wrapper building
a throwaway `ToneLut` over `Region::whole(size, 1)`.

**Display bounds** (`tone::Stretch`, chosen by `tone::stretch`): `Full` — the nominal
range for integers, the data extent for floats — for the full-range tones (operators,
Raw); `Extent` — the frame's own min/max (`value_extent`) on a >8-bit frame, the nominal
0..=255 on an 8-bit one so it still displays 1:1 — for Linear / Colormap with the clip
off; `Clip(pct)`, a per-tail percentile stretch (default **0.01%**). Bounds are
content-invariant per frame, memoized in `FrameData`'s `OnceLock` cells.

**Tone modes & C++ post-processing.** Each pane picks a `ContrastMode` plus
`ToneOptions` (edited in the Transformations popup, §9):
- **Linear** — min/max map (the frame's extent → [0,255]; an 8-bit frame keeps
  0..=255) with an **optional per-tail percentile clip**: `ToneOptions.clip` is a toggle (`enabled`) + the percentile
  (`clip_bounds(percent)`). The clip **defaults on for >8-bit** sources (robust
  auto-contrast) and **off for 8-bit** (which displays 1:1); both the toggle and the
  percentile are seeded in `add_pane` and editable per pane. The default mode.
- **LUT_ALPHA** — full-range map then the proprietary operator at full strength
  (no options; ignores the clip). Knobs slot in via `draw_tone_options`.
  **GPU builds** (LUT_ALPHA and Details; `imageproc::OPS`' `gpu_library`, so a further
  one is a library name): an optional GPU library (`libcim_lut_alpha_gpu.so`,
  `libcim_details_enhanced_gpu.so` — same symbols and parameters) loads into its
  operator's slot in `imageproc::GPU` beside the CPU one. Which runs is **one machine
  setting**, not a pane's: `Config::gpu_operators` (*Settings > Image operators > GPU
  operators when available*, default on; read from the retired `lut_alpha_gpu` key too),
  mirrored into the process-wide `imageproc::set_gpu_operators` like `force_ops_non_u16`.
  `Ops::for_tone` resolves the **effective** build per operator into `Ops::gpu` (GPU when
  the setting is on and it is loaded, or when it is the only build), so the toggle changes
  nothing for an operator without one; it is part of the instance key (`ensure`) and of
  `tone_sig`, so a flip rebuilds and re-renders — and the export, building its `Ops`
  through the same function, runs the same build. A GPU library whose schema differs from
  the CPU one's is refused (`schemas_differ`), and `gpu_mismatch(op)` names the first
  difference in the Settings hover (`draw_gpu_status`, beside the toggle, also lists the
  GPU builds loaded). Floats compare **by bits**: an unbounded `min`/`max` is `NaN` by the
  ABI, and a derived `==` refused two identical libraries. Each build's one-time device
  start-up (~0.2 s) is paid by `warm_gpu(op)` on a thread of its own the first time `stage`
  sees a pane run that operator on the GPU, which then reads the optional
  `cim_<op>_backend_active` (`gpu_backend(op)`) so Settings can say when the build fell
  back to its CPU code.
- **Boost** — a second proprietary auto-contrast tone with **exactly LUT_ALPHA's
  behaviour** (own library `libcim_boost.so`, `Ops.boost`, same ABI, same exemptions),
  an alternative to it rather than a stage after it. Everything that exempts an operator
  tone — clip (`tone::stretch`), Share clip, region tone / export crop (`tone_region`,
  `tone_sig`) — reads **`ContrastMode::full_range()`** (`is_operator()` plus Raw), and the
  tone picker gates each operator tone on `ContrastMode::library_loaded()`, so a further
  operator tone joins those rules by adding itself to `is_operator` and `library_loaded`.
- **Colormap** — false-colour a **mono** frame through a palette (`crate::palette`:
  viridis / turbo / diverging), using the **same window/clip bounds as Linear**; a
  display-only tone (no operators), rendered via `FrameData::render_cmap` (a per-value
  RGB table in the pane's `ToneLut`) — synchronously when small, on the render pool when
  not, like any other tone. Multi-channel frames fall back to the
  plain render; each texel is still one true source sample (only its colour is the
  palette). The diverging ramp suits a signed **Sub** Compute pane (zero → white).
- **Raw** — the samples **untouched**: an 8-bit frame shown 1:1 (`v` → level `v`). Offered
  in the picker only for 8-bit mono / RGB, non-mask media (`tone::raw_accepts`). It joins the
  operators under **`ContrastMode::full_range()`** — the predicate every exemption reads
  (clip, Share clip, global statistics, manual curve, region tone, export crop) — so its
  bounds are the plain full-range map with no special path; it also drops Details
  (`ops_of` / `ExportPane`). A deeper frame reached through a synced tone gets that same
  full-range map. `--tone raw`.

Plus a per-pane **Share clip** toggle (`ToneOptions.share_clip`) that locks the pane's
display bounds to the **Control** media's own `[lo,hi]` (`control_clip_bounds` — the
Control pane's clip / full-range map on its current frame) instead of computing its own,
for any non-operator tone (not LUT_ALPHA / Boost), so panes are **locked to identical display bounds** and real
intensity differences show as brightness rather than being hidden by per-pane
auto-normalisation. `tone_curve` splits into `own_tone_curve` (a pane's own window —
`own_window`, below, then `tone::frame_bounds`, §2) and the Share-clip path (which reads the
Control's `own_tone_curve`, so it can't recurse; `shares_control_tone` is the predicate); the effective bounds move with the Control pane's frame/clip, so `tone_sig` folds
in the Control frame's identity (`control_frame_key` — pane index + frame `Arc` pointer)
plus its clip/region inputs (cheap — never the computed percentile). Edited in the popup's
**Share clip** row (greys out the clip when on), and round-tripped via `--share-clip`. For
export the bounds are **recomputed per exported frame** (not frozen): a share-clip
`ExportPane` carries a `share_clip` flag, and the plan holds one `ExportPlan::control`
(`ControlBounds` — the Control media's source + its clip/region snapshot, both taken through
`tone::stretch` / `tone_region`); `compose(t)` decodes the Control's frame for `t`, computes
its bounds with the same `tone::frame_bounds` the live path calls, and pushes that one shared
window onto every share-clip pane — so an animated Control is tracked exactly as the live view
tracks it.

Plus a per-pane **Global statistics** toggle (`ToneOptions.global`, popup row between Clip
and Share clip, `--global-stats`): a non-operator tone maps `[min, max]` over **every frame of
its media in memory** (`Media::resident_extent`) instead of the frame's own bounds — one fixed
stretch while a sequence plays. On a **float** media it overrides the clip (the clip row
greys out); on an **integer** one with the clip on it **clips every frame in memory together**
(`wants_global_clip`): each frame's per-value counts, trimmed to the values it holds
(`FrameData::level_counts` → `media::LevelCounts`, memoized), are computed off the UI thread
on `Workers::counts` in batches of `COUNTS_BATCH`, and `drive_global_clips` (each `tick`, after
eviction) keeps the pane's `media::CountsSum` in step with residency — adding frames whose
counts landed, subtracting evicted ones, freeing the sum when the pane stops using it.
`CountsSum::clip_bounds` walks the sum with the frame clip's own walk (`percentile_walk`), so
one frame in memory gives exactly that frame's clip (`the_global_clip_is_the_clip_of_the_frames_pooled`,
`a_global_clip_pools_the_frames_in_memory`). **Until every frame in memory has been counted
once** (`CountsSum::ready`, which then stays set while later frames await theirs) the pane keeps
its own clip (`global_bounds` → `None`): passing through the min/max on the way flashed the
whole screen.
Neither overrides a region (`tone_region` still wins). `CimApp::global_bounds` is the one predicate, read by
`own_window` — so a **Share clip** pane whose Control is on global statistics locks to the
Control's global bounds with no extra path. **Cached, never scanned on the UI thread:** each
frame's sample extent is memoized on the frame (`FrameData::value_extent`, a `OnceLock`) and
computed **on the decode worker** as the frame is decoded (and in `SeqCache::insert` for the
frames that arrive another way), so `resident_extent` is a fold over known values. Bounds
grow / shrink as frames load / evict, so `tone_sig` hashes the bounds themselves (the pane's,
and the Control's for a Share-clip pane), as does the hover preview's key through it. Export
pins the live global window as the pane's fixed `ExportPane::window` (for a Share-clip pane
with a global Control too, instead of the per-frame `ControlBounds`).

Plus a per-pane **Invert** toggle (`ToneOptions::invert`, the last row of the
Visualization group, before the Overlay; `--invert`): every channel `255 − v` **after the
whole tone** — curve, palette, operators, Details — so it swaps black and white on exactly
what was shown. `imageproc::Display::invert`, applied by `render_display` /
`render_display16` (`65535 − v`) through `RgbaSink::invert`, and after the inline renders
(`stage`, `render_region`, thumbnails); part of `tone_sig`; the GPU path doesn't take it.
Overlays are drawn over the inverted image, uninverted.

**Bits** (`ToneOptions::bits_off`, `--bits-off 0x00f0,…`): the first section of the
Transformations panel, collapsed by default, shown only for an integer (8- or 16-bit),
non-mask frame. A **Reset** (every bit back on, greyed while none is off), then one small toggle per bit, top bit to bit 0 (16 to a row when they fit,
else 8, `draw_bits`); a bit no sample sets (`FrameData::bits_used`, an OR scan run on the stats
worker and cached per frame in `Pane::bits_used`) shows off and disabled. A bit turned off reads as 0: the
render's curve carries the kept mask (`Curve::with_keep` — `map_u8` / `map_u16` map
`v & keep`, so the integer tables, the operator input and the small-output arithmetic all
take it), applied by `CimApp::render_curve` at every render site (job, inline, region),
the export (`ExportPane::keep`) and the thumbnails. With any bit off, an automatic tone
maps the **kept bits' range** — `0` to every kept bit up to the frame's highest set one
(`tone::Stretch::Bits`, from the memoized extent), over the clip, global statistics and a
region (`own_window`); a manual curve still applies, and a full-range tone keeps its own
map. Rides the Visualization sync; part of `tone_sig`; on the GPU path an integer frame takes it through the CPU-built table (a float has no bits).

(The old separate **Linear + Clip** mode was folded into Linear's clip toggle.)

**Tone curve (`crate::curve::Curve`).** Every render maps through a `Curve` — points
`(native value, display level 0..=255)` joined linearly and held flat past either end — not
a bare `(lo, hi)`. All the bounds machinery above still yields `[lo, hi]`, wrapped as
`Curve::linear(lo, hi)`, whose map is **bit-identical** to the old `(s - lo) * 255/(hi - lo)`
(empty and inverted windows included; `a_linear_curve_maps_exactly_like_the_old_window`). A
**manual** curve, `ToneOptions::curve` (`None` = automatic), is edited on the
Transformations histogram (§9) and **overrides the clip, global statistics and region tone**,
but not Share clip, which locks to the Control's curve (`tone_curve` → `control_curve` →
`own_tone_curve`; `manual_curve` is the one predicate, ignoring operator tones). The
precedence itself — manual curve → global statistics → the frame's bounds under its clip
and region — is stated once, in `CimApp::own_window` → `ToneWindow { Fixed(Curve) | Frame
{ clip, region } }`, which the live render, the hover preview and the export all read
(the export pins a `Fixed` window and recomputes a `Frame` one per exported frame). `ToneLut`, `imageproc::Display`, `gpu::Tone`, thumbnails
(`thumbs::Window::Fixed`) and `ExportPane::window` all carry the curve; the 16-bit operator
input scales its levels by 257. The GPU's **float** kernel only maps `[lo, hi]`
arithmetically, so `stage` keeps a float frame on a non-linear curve on the CPU (integer
frames index the table, which carries any curve). Round-tripped by `--curve`.

Plus a per-pane **DETAILS_ENHANCED** toggle. The proprietary operators
(`imageproc.rs`) run on a **single-channel 16-bit** render
(`render_into_gray_u16`, mapping the same `[lo,hi]` bounds to `[0,65535]`, one
sample per pixel) so they see full native precision, then the result is expanded
back to grey RGBA and downscaled to 8-bit for the texture. **They run only for
single-channel, non-mask frames with the operator library loaded** — native
`uint16`, plus `uint8` / float while the **"Force operators on non-uint16"** setting
(`Config::force_ops_non_u16`, on by default) is on. Those are scaled to `[0,65535]` by
the same render: an operator tone uses full-range bounds, so `uint8` maps from
`0..=255` and float from its value extent. The app mirrors the setting into the
process-wide `imageproc::set_force_non_u16` (read off the UI thread by the render
workers and the export) and drops every texture and cached region when it changes. Otherwise LUT_ALPHA / Boost / Details fall back to the plain 8-bit LUT render
(`render_into`). **One predicate decides when the operators run —
`imageproc::ops_active(frame, ops)`** (folding in `imageproc::accepts` +
`lut_alpha_available`/`boost_available`/`details_available`, and excluding masks); the UI-gating
`pane_is_op_input` and the pane-indexed `CimApp::pane_ops_active` sit alongside it.
The heavy render **tail** (gray16 render → operators → expand to RGBA, else plain
LUT) is itself a **single function, `imageproc::PaneOps::render_display`**, so the
paths that use it match pixel-for-pixel by construction rather than by discipline.
It takes a **`media::Region`** (`origin`, `out`, `step`) rather than a whole frame, and so
do the three renders under it (`FrameData::render_lut` / `render_cmap` /
`render_gray_u16_lut`). One descriptor covers all three shapes — the whole image
(`Region::whole(size, 1)`), a decimated whole image for a minified pane, and adaptive
mode's viewport region — which is what keeps them **one** function each instead of a
whole-image and a region copy that would have to be kept byte-identical by hand.
`Grid::contiguous()` still recognises the full-image case, so the parallel fast path is
unaffected. The small-output shortcut (map arithmetically instead of building a 64 Ki
table) keys off the **output** size alone: it is bit-identical to the table either way
(the table's entries *are* `map_u8` of their index), which is what lets a region and the
whole-image render it must match sit on opposite sides of the threshold.
**The operator tail is parallel and allocation-free around the C++ call**, matching the
one parallel pass a plain pane makes: `render_gray_u16_lut` splits past `PAR_MIN_PX` like
`fill_lut` (by pixel index when `contiguous()`, by output row for a decimated image or a
region), the grey→RGBA expansion is `media::expand_gray16` (the sink's `par_gray` /
`extend_gray`, never per-pixel pushes), and `PaneOps` keeps the 16-bit buffer and the
Details companion across frames (`PaneOps.gray` / `.companion` — one owner thread, so no
locking; the display RGBA itself can't be reused, it leaves with the texture). The
`CIM_DEBUG` profiler times the expansion as its own row (`TailTimes.expand`, `Metrics.expand`).
It runs in two places: the **export worker** (`export.rs::ExportPane::render` — on
the **cropped region only**, §10) and, for live view, the off-UI-thread
`renderer.rs` `RenderPool` (`renderer::Worker::render`). `stage` splits by weight:
**small renders stay synchronous**
(cheap `render_lut`), while **LUT_ALPHA / details on an accepted
frame — and any render producing ≥ `ASYNC_RENDER_PIXELS`
(~1 MP) of *output texels*** — go off-thread to
`render_display` (the worker's plain-LUT path is pixel-identical by test): a big
synchronous LUT render is itself tens of milliseconds, and on the UI thread it
blocked a whole update — a visible hitch whenever playback stepped while the user
panned. The worker also does the `ColorImage::from_rgba_unmultiplied` conversion (a
full-buffer copy, several ms on a large frame) and hands back a ready `ColorImage`
(`RenderDone.image`), so the UI thread only queues the texture delta (`tex.set`).
The threshold counts **output** texels, not source pixels: a heavily minified pane
stays synchronous because its output really is small, while a lightly decimated
render of a very large frame is still tens of megapixels and belongs off-thread.
`step` is **not** part of the gate — the worker renders at the job's `region`
(`RenderJob::region`, whose `step` `upload_tex` tags the result with), so a decimated
result commits like any other. (Requiring `step == 1` here is what put an adaptive pane's
capped base render back on the UI thread every playback frame, where it also lost
`fill_lut`'s parallel path — see §7.1.) **GPU mode still requires `step == 1`**,
because `tone_into` always maps the whole frame at full resolution and tags the
texture `step: 1`, which a decimated pane's commit could never match.

**The job carries the whole tone (`imageproc::Display`: window, palette, operators, Invert), not
just the window** — built for every live render of a pane by one method, `CimApp::display_of`. It used to carry only `(lo, hi)` and the operator flags, so a Colormap
job would have come back grey — which the live path papered over by keeping *all* Colormap
renders synchronous. The adaptive region path had no such guard, so a Colormap region past
`ASYNC_RENDER_PIXELS` rendered in plain grey: a **band** of zooms, wide enough for the
region to exceed 1 MP but zoomed in enough for `roi_plan` to still engage, whose edges moved
between paused and playing because `COVER` sizes the region
(`worker_renders_the_colormap_palette`). The palette rides in the job now and the `!cmap`
exclusion is gone from both dispatch sites — a big false-coloured frame goes off-thread like
anything else.
The export worker honours the pane's **clip toggle and
percentile** too (`ExportPane.clip: Option<f32>` → `clip_bounds`/`display_bounds`),
so an exported frame matches the live view's tone exactly.

The operators are **loaded at runtime** (`libloading`, Linux-only) at startup
(`imageproc::init(dir)`) from **three separate libraries**, one per operator, by
their file names (plus the optional GPU builds of LUT_ALPHA and Details, above) — `proprietary.yaml`'s (§12.2), else the placeholders in `imageproc::OPS`,
with the display names and C symbol prefixes resolved the same way (`imageproc::Op`). The
directory is the **Library folder** Setting (`config.cpp_lib_dir`): when set,
each lib is loaded as `<dir>/<name>`; when empty, it defaults to a **`LIBS`
folder next to the cim executable** (`<cim location>/LIBS`), and only if the
executable path can't be resolved is the bare name left to the loader search
path (`LD_LIBRARY_PATH`) — see `cpp_lib_dir`. Not linked at build time; a missing
library is silently ignored. Changing the folder in Settings **auto-loads**
without a restart: `update` notices `cpp_lib_dir` changed and calls
`CimApp::load_cpp_libs` → `imageproc::load_missing`, which only ever *adds* a
not-yet-loaded library, never unloads one, so it can't dangle the
`apply`/`destroy` pointers copied into live render/export instances (it then
invalidates textures to re-render when something newly loads, naming what loaded).
Which libraries are present / loaded is reported as an `imageproc::Libs` (one flag per
operator, `names()` for the Settings indicators) rather than positional bools. Repointing an
*already-loaded* operator at a different folder still needs a restart. The operators are **heavy, size-dependent
C++ objects**, so the C ABI is a **create/apply/destroy lifecycle** per operator
(`cim_<op>_create(w,h)` → opaque handle, `cim_<op>_apply(handle, data, len)` on a
**single-channel 16-bit** buffer `len == width*height`, `cim_<op>_destroy`).
**DETAILS_ENHANCED's `apply` takes a second buffer** — the **after-LUT 8-bit**
companion of the same frame: the **current view LUT output** (the 16-bit buffer
after any LUT_ALPHA / Boost, else the linear/clip map, downscaled to 8 bits, built in
`PaneOps::apply`) — so it sees whatever tone the pane is actually showing, not
just the raw 16-bit data.
`imageproc::PaneOps` holds one pane's instances, created lazily and kept in a small
**per-size LRU list** (`INSTANCES_PER_OP` = 3), so heavy construction is paid once per
input size — and adaptive rendering's base/region size alternation (§7.1) reuses both
instead of rebuilding twice a frame; it is owned by the pane's render worker thread
(and by each export pane), so an instance is only ever touched by one thread. Each operator is independent: a missing library
disables only its own feature (`lut_alpha_available` / `boost_available` /
`details_available`). See
`INTEGRATION_CPP.md` for the contract and how to build the `.so`.

**Operator parameters and presets (`op_params.rs`, `canvas/op_params_panel.rs`).** A
library may also export the optional parameter ABI (`cim_<op>_param_*` / `_preset_*` /
`_create_with`, all seven or none — any of the three operators, under its own prefix): its
parameters and its presets, copied once at load into an `op_params::Schema`
(`imageproc::schema(op)`). An operator tone then gets a **Preset** row under LUT in the
Transformations panel, and DETAILS_ENHANCED one under the Details toggle while it is on
(`draw_op_preset_row` — library then user presets, so switching is one
click), and the **⚙** right of it opens a panel docked to its right (one panel, open for
the tone operator or for Details — `OpPanel.open: Option<PanelFor>`; `PanelFor::Tone`
follows a LUT_ALPHA ↔ Boost switch) (`util::dock_beside`, shared with the export
preview): a preset dropdown — the library's, then the user's own with Rename / Delete buttons,
plus Save as / Reset — and every parameter below it. The pane's choice is
`ToneOptions::op_params` (`OpParamSel`, one selection per operator — a pane runs a tone
operator and Details together — so it rides the Visualization sync); `None` per
operator is the library default and builds through plain `create`, exactly as before. Values
are **interned** (`op_params::intern` → `ParamsRef`, a hash of the values) so the tone,
`Ops` and `Display` stay `Copy` and `tone_sig` folds the reference in. **Every parameter is a
construction parameter**: `PaneOps` keys instances on `(size, ParamsRef)` and builds through
`create_with`, and the panel commits an edit only on release (a drag lives in a draft), so a
drag isn't a storm of heavy constructions. `Ops::for_tone` is the one mapping from a tone to
`Ops`, used by `ops_of` and `ExportPane` (which carries `op_params`), so the export builds the
same instances. User presets are saved by parameter **key** in `op_presets.json` beside the
config (§12), so a library that reorders parameters still reads them; `--op-params` round-trips
a pane's values (§11).
**A parameter is a variable number of elements** (`op_params::ParamInfo`): each element
`width` numbers, float or int; the count bounded by `[min_count, max_count]` or **set by an
int scalar** (`count_from` — `window_count` sizing `windows`). `Shape::List` draws one panel
row (a scalar, a list, + / − at its end when it may resize); `Shape::Rows` one row per element
(`[l1 c1; l2 c2]`), under its `col_names`, + / − per row unless driven. A parameter holding
more than `FOLD_OVER` (6) numbers — a matrix — is **folded** to its size and a *Show* until
unfolded (`OpPanel::unfolded`, per operator and key, for the session): too big to edit
faithfully, and it would bury the rest. A value set
(`op_params::Values`) holds each parameter's numbers flat; `flatten` hands the library a
`counts` array beside them (`create_with(w, h, counts, nparams, values, n)`), and
`preset_values` is called twice (size, then fill). **`Schema::normalize` is the one fix-up**
every edit, user preset and replayed `--op-params` goes through — numbers clamped, counts
clamped, a driven count following its driver (new elements: the default preset's, else a
copy of the last) — and `Schema::fits` is what `ensure` checks before anything crosses. A
parameter list `Schema::new` rejects loads the operator without parameters. Keys stay flat in
`op_presets.json` and the view command (`windows=8/8/32/32`). The placeholder
`cpp/lut_alpha.cpp` exercises every shape, and `the_placeholder_library_s_parameters_round_trip`
loads it built (`CIM_TEST_OPS_DIR`, skipped when unset); `cpp/details_enhanced.cpp` exports
two scalars and three presets, loaded by `the_placeholder_details_library_takes_parameters`.

**Off-thread live render (`RenderPool`, §5-ish).** For a heavy pane, `stage`
computes a cheap parameter-only `tone_sig` (contrast/clip%/details/region), and
if no texture of the target `TexKey` is on screen or staged, submits a `RenderJob`
(frame `Arc`, pre-computed `lo/hi` bounds, the pane's `Ops`) and returns not-ready — the
pane keeps showing its last committed frame. Every job is filed in `app::workers::Workers`
under a **tag** the result echoes (`render` / `land`), with what it will land as
(`Flown::Base(TexKey)` or `Flown::Region(RegionKey)`) and whether it renders ahead of
playback: one job per pane for what it shows next (`next_busy`), so rapid tone/frame
changes coalesce, plus the frames rendered ahead (§7.4). Matching by tag rather than by
pane is what lets a pane have several in flight, and drops a result from a pane's
forgotten worker. `pump_render` (each update) stages finished jobs (not `front` — the
lock-step commit flips them); the `TexKey` lets a landed texture be recognised as current
or re-requested. The pool runs **one worker thread per pane**
(keyed by stable pane `id`, spawned lazily on the pane's first heavy render,
dropped by `renderer::RenderPool::forget` on close/reload): different panes render
**in parallel**, while a single pane's operator calls stay **serialised** on its own
thread. That per-pane thread is the sole owner of the pane's (future) proprietary
operator instances — heavy to construct, dimension-keyed, not assumed reentrant — so
they need no locking. A pane's jobs run in the order queued.

**Region-driven tone (`Pane.region_tone`).** When pinned (§9), a pane's linear
bounds come from the shared stats region via `region_display_bounds` — the region's
min/max (clip off) or its per-tail-percentile clip (clip on). Pixels outside the
region that exceed these bounds are clamped (the LUT saturates). LUT_ALPHA / Boost
still run over the whole image. Recomputed on each texture rebuild; replicates to all
panes. **An export crop drives the same thing:** while the Export panel is open and a
crop is set **and switched to Local** (`Export::local`, default Global — the switch right of
its size box, §10), every non-full-range pane's bounds come from `export.region` (taking
precedence over `stats_region`), so the live view previews the region-restricted tone
the export composites; `tone_sig` folds the crop rect in so panes re-render when it
changes/clears.

That precedence — **Local export crop → Local stats region → whole frame**, never for
an operator tone (LUT_ALPHA / Boost) — is `CimApp::tone_region(idx)`, the one place it is stated. It is *policy*;
the maths it feeds is `tone::frame_bounds` (§2). The export snapshots the method's
result into `ExportPane.region`, so a region-pinned pane exports with the bounds it
displays (§10) — it previously had no region on the export side at all.

**Texture filtering:** always **nearest**, at every zoom, both magnification and
minification (`TextureOptions::NEAREST`). The tool is pixel-accurate — an on-screen
pixel must be a true source sample, never a blend — so there is no interpolation option
anywhere (display or export).

### 7.1 GPU display path (`gpu/`, optional — **shelved**, see 7.2)

**What it is.** The path is **opt-in and currently hidden**: `config.hardware_accel` (the
*Hardware acceleration* checkbox in Settings) is off by default, and the checkbox is only
shown — and `wants_gpu` only ever returns true — when the app was launched with
**`CIM_GPU=1`** (`gpu::exposed`). An ordinary run is the CPU
path exactly as it was before this module existed. When it is on *and* the machine has a
hardware adapter (`gpu::wants_gpu`), `main` asks eframe for the **wgpu** renderer
instead of glow, `CimApp` wraps eframe's own device
(`gpu::GpuContext::from_render_state`), and `stage` hands the large full-resolution
renders to `gpu::GpuToneMapper` instead of the render pool. The toned pixels are written
into a `wgpu::Texture` registered with egui (`gpu::GpuTex`, `CachedTex.image ==
TexImage::Native`), so they never enter system memory.

**Why (and why not just "the CPU map, elsewhere").** The CPU tone map is already
row-parallel and near memory bandwidth, so a compute pass that reads its result back
saves nothing — the readback costs what the map saved. The gain is **residency**: a
frame's samples are uploaded once (keyed by the process-unique `FrameData::uid`, since a
pointer would alias after an LRU eviction) and stay in VRAM, so **re-toning** it —
dragging the contrast slider on a 4096² image — is a table upload plus a dispatch instead
of a full-image map plus a full-image texture upload. Playback gains little; that is
expected, and the sample upload is still half the bytes of the RGBA one it replaces.

**Exactness.** The GPU is held to the same bar as the CPU render paths, not a looser one.
Integer sources do **no arithmetic on the GPU**: they index the very table `ToneLut`
built on the CPU (`FrameData::tone_table_rgba`), with the mask rule and the Colormap
palette already folded in, so they are bit-identical by construction. The compute pass
writes a **buffer** which is byte-copied into the texture, rather than writing a storage
texture — that would have inserted an f32→unorm8 quantisation whose rounding the specs
pin only to within 0.6 ULP. Only float sources compute anything, mirroring `map_u8` term
for term; they are tested to ±1 code value (denormal flushing) with NaN/±∞ pinned
exactly. Filtering stays **NEAREST**, as everywhere else.

**Scope.** Only `step == 1` renders of frames ≥ `ASYNC_RENDER_PIXELS` — exactly the
renders the CPU path already judged too big for the UI thread. Panes running the
proprietary C++ operators are excluded outright (closed-source CPU code owned by the
pane's render thread). Decode, the export composite and the Compute reductions are
**deliberately** not on the GPU — see the `gpu` module docs for the reasoning on each,
notably that Mean/Std accumulate in `f64` (which WGSL has no equivalent for) and that
Add/Sub would lose on the readback, their float result being larger than the inputs.

**Backends: `PRIMARY`, never GL** (`gpu::BACKENDS`, handed to *both* the startup probe and
eframe's `WgpuConfiguration`, so the two cannot disagree). A run without acceleration is
already on **glow**, eframe's own OpenGL renderer and the tested path for every VNC /
software-GL machine — wgpu's GLES backend would be a second, worse OpenGL, and it
`unwrap()`s `eglMakeCurrent`, so a display that answers `BadAccess` takes the process down
inside eframe's setup before any fallback here can run. No Vulkan adapter is therefore the
same outcome as no card at all: the CPU path.

**The probe can be wrong, so the start is retried.** The probe has no window, so it can
only answer "this machine has a Vulkan device", not "that device can present to the window
this app is about to open" — a remote / VNC / headless-X session is where those differ. And
eframe does **not** fall back on its own: `run_native` dispatches to `run_wgpu` and returns
its error. So `main::run` is a function taking the renderer, called twice: the wgpu attempt
first and, on `Err`, the whole run again on glow (a line on stderr, and under `CIM_DEBUG` a
log). Hence `cli::Input` / `cli::ViewState` are `Clone` — eframe's app creator is `FnOnce`,
so the second attempt needs its own copy.

**The toned texture is `Rgba8UnormSrgb`** (`GpuTex::FORMAT`), which
`register_native_texture` requires: egui's own managed textures are sRGB and its shader
assumes what it samples is already linear. A plain `Rgba8Unorm` holds the identical bytes
and still draws, but they are then read as linear and gamma-encoded a second time — the
GPU pane looks lighter and flatter than the CPU render of the same pixels, i.e. like a
different tone window, and only above the decimation threshold where the GPU takes over.

**Falling back is the normal case, not the error case.** A machine with no adapter never
builds a context, and a software adapter (llvmpipe) is refused outright — it is slower
than the CPU path it would replace, so taking it would make the toggle a pessimisation.
Any failure — a frame past the device's buffer limits, a lost device —
drops `CimApp.gpu` for the rest of the session, logs under `CIM_DEBUG`, and falls through
to the CPU render *in the same call*. **glow remains the default renderer** and is what
every run with the toggle off — the default — uses, unchanged.

### 7.2 Why the GPU path is shelved (and what was measured)

Kept compiled, tested and documented rather than deleted, behind `CIM_GPU=1`, so the work
can be picked back up. On the deployment it was built for — an **NVIDIA card driven over
VNC** — it measured as a loss on every axis that matters. What was actually found, because
the conclusion is about the *display stack*, not about the tone map:

- **The tone map itself is excellent.** Re-toning a frame already resident in VRAM is
  **under 1 ms**, against ~7 ms for the CPU render. Residency does exactly what §7.1 claims.
- **The frame rate never sees it.** The wgpu renderer costs more per frame than glow does
  there whatever the tone map does, so the win doesn't reach the update.
- **It tears.** A seam between two halves of the window showing different frames — and it
  happens while merely *panning a still frame*, where `stage` early-outs and no render is
  dispatched at all. So it is the Vulkan → X → VNC presentation path, not anything this
  module writes. `PresentMode` is already `AutoVsync` (FIFO) and
  `desired_maximum_frame_latency: Some(1)` changed nothing.
- **It cannot be moved off the UI thread there.** Running the tone map on the pane's render
  worker — the obvious fix for it being synchronous — made a 4.5 ms render take **170 ms**,
  on a *single* pane. The device is monopolised by a presentation slow enough that any
  concurrent use of it queues behind. (Committed and reverted; the reverted commit is worth
  reading before trying it again.)

None of this rules the path out on a **local display**, which is where it should be
evaluated next; that is what the env var is for. Note also that the interaction the path
exists to accelerate — dragging the clip percentile — turned out to be gated by a CPU
percentile scan in front of the render, in *both* modes (§7.3), so the GPU's sub-millisecond
re-tone was never what the user was waiting on.

### 7.3 Percentile histogram memoization (`media/percentile.rs`)

`stage` calls `tone_curve` → `own_tone_curve` **on the UI thread** every update, and
`clip_bounds` memoizes only the default 0.01% — "any other percentile is computed fresh".
Fresh meant re-binning the whole image, so dragging the clip slider scanned ~16.7 M samples
per update on a 4096² frame: ~12 ms of `update`, in CPU and GPU modes alike.

The histogram is a function of the **frame alone**; only the walk over it depends on the
percentile. So the binning is split out (`bin_rect_int` / `bin_rect_float`) and memoized
per frame (`FrameData::hist_int` / `hist_float`, `OnceLock` beside `bounds_full`/`bounds_clip`),
turning every percentile after the first into a walk over 64 Ki bins instead of a scan over
however many million samples. **Whole-image rectangles only** (`covers_frame`) — a right-drag
region bins its own pixels, and is small; the float table is additionally only reused when the
call's `extent` is the frame's own, since the bin edges depend on it.

Bounded on purpose: the integer table is kept only when it is ≤ 1/`HIST_CACHE_RATIO` (1/16) of
the frame's sample bytes, so it is noise for the large frames where the scan is expensive and
skipped for the small ones where the scan is already cheap — worst case a 6.25% overshoot of
`cache_budget_mb`. The float table is a flat 16 KiB (`FLOAT_BINS` = 4096) and always kept.
Results are **identical, not close**: both paths call the same binner, and
`the_memoized_histogram_changes_no_bounds` holds a reused frame against a freshly built one
across a spread of percentiles.


### 7.4 Rendering ahead of playback (`render_ahead`, `app/decode.rs`)

Playback used to keep **one** frame in flight: a step was picked, staged, rendered, and only
committed once it landed — so its frame rate was bounded by the render's *latency* (plus a
UI update per hop, each held to the display's refresh), not by how many frames per second
the workers could actually produce. While playing, `refresh_textures` now ends with
`render_ahead`, which keeps each displayed, advancing pane's worker busy on the frames after
the one being staged, so a due step usually finds its textures already staged and commits
the update it is due:

- **Which frames.** `upcoming(panes, depth)` — the walk `prefetch_playback` also uses, so
  decode and render agree — follows `advance_playback` exactly (loop window, frontier hold,
  fast-forward stride) and, when the display can't keep up with `fps`, the stride the commits
  are actually taking (`Playback.steps_per_commit`, an EMA). Dispatch is round-robin by
  distance (`interleave_prefetch`), so no pane's burst starves the one gating the commit.
  Only decoded frames are rendered; `prefetch_playback` decodes at least one further.
- **Every step, when renders are cheap** (`ahead_stride`). The commits take a varying
  number of steps (2, 3, 3, 2… for 2.6 on average), so frames rendered at the *average*
  stride left the frame a 2-step commit lands on unrendered: that step waited, and a step
  that waited also gives up the time it was owed — 160 fps asked on a ~60 Hz display
  played at ~119, a third of the steps waiting. While rendering every step would take at
  most `RENDER_EVERY_STEP_LOAD` (0.6) of the time — **summed over the shown panes**
  (`2 × Σ render_ema × fps`: each pane has its own worker, but they share the budgeted rayon
  pool and the cores) — every step is rendered, so any count lands on a ready frame; dearer renders keep the commits'
  stride (`commit_stride`). Uploads stay about one per commit even so: the frame a commit
  needs is uploaded first and fills the one-step upload budget (below). The decode prefetch keeps the commits' stride either way —
  decoding the skipped frames would cost reads, not just a render
  (`cheap_renders_cover_every_step_a_commit_may_take`). `step_ready` also counts a frame
  `stage` would render inline (a plain render of a small output) as ready.
- **How deep.** `render_ahead_depth` covers a render's latency at the playback rate (two jobs
  a frame — base and region — measured per pane by `render_ema`, always on like the decode
  EMA; the slowest shown pane sets it),
  plus one — and, rendering every step, the steps one commit takes plus one — within
  `RENDER_AHEAD_MIN`..`RENDER_AHEAD_CAP` (2..8); `AHEAD_BYTES` (256 MiB, shared between the
  panes) stops a pane earlier for big frames.
- **What is queued.** Base jobs (`base_job`, shared with `stage`) and region jobs
  (`render_region` with `ahead`, which always goes off-thread) filed as *ahead* in
  `Workers`, at most `2 × depth` per pane. The textures are staged under their `TexKey` and
  declared wanted (`PaneTex.wanting`) so nothing reuses them; the regions are protected in
  the cache through `Pane.region_ahead` (`live_regions`).
- **Nothing stale is ever shown.** Everything is filed under its whole identity — `TexKey`
  (frame, tone signature, step) and `RegionKey` — so a frame rendered for a tone or zoom since
  changed never matches and is trimmed / retired; during interaction playback drops back to
  rendering on demand until the queue refills. A **Share clip** pane is left out: its tone
  follows the Control's *current* frame, so a frame rendered ahead could never match. The
  GPU display path is left out too (it tones the shown frame itself).
- **Several steps due** (the display slower than `fps`): `advance_playback` lands on the
  furthest due frame already rendered on every displayed pane (`step_ready`) and keeps the
  steps it didn't take owed in `accum`, so the sequence keeps its rate. `steps_per_commit` —
  the stride `upcoming` renders at — averages the steps one **presented frame** spans
  (`present_secs × fps`, at least 1), not the steps taken (they can't exceed what the stride
  already rendered, so it could never grow) nor the steps due at a commit (a hold, below,
  inflates those to the very stride it held for: a stride of 2 once reached — a slow start
  on 3000×4096 frames — then showed every other frame for good). When the steps due dip below
  that stride, the frame due was never rendered: if the one a step further is, playback
  **holds** the current frame one more update (time still owed) and lands on it next, rather
  than wait on a render; with nothing rendered it takes them all and waits, as before. It
  never holds **twice in a row** (`Playback.held`): at `MAX_SKIP_SECS` per step or slower
  (≤ 10 fps) no more than one step is ever due, so a second hold would never end — playback
  froze (`a_stale_commit_stride_neither_skips_nor_freezes`).
- **Known cost.** A pane's worker runs its jobs in order, so after a seek while playing the
  newly wanted frame can queue behind up to `2 × depth` jobs rendered ahead for the old
  position (tens of ms at typical render times) before the queue refills from the new one.

**Uploads are spread out, and done before the frame is due.** egui copies every texture
handed to it during an update in the paint right after, on the main thread (glow can't upload
from another thread). A frame rendered ahead is therefore uploaded while earlier frames are
still on screen — but a burst of them (the queue refilling after a seek or at the start)
would all land in one paint and stall it. So a frame rendered ahead lands in
`Workers::uploads` as a CPU image, and `drain_uploads` (end of `pump_render`) uploads them
nearest first within `upload_budget`, and at least one per update whatever its size. While
playing the budget is **one step's worth** — the texture bytes one commit shows (`step_bytes`,
measured at each commit) — so every update uploads about the same amount: the paint copies
whatever was uploaded, and a looser budget (it was once `max(32 MiB, 2 × step)`) let the
render queue's bursts through, so the paint swung between ~3 and ~20 ms and the frame rate
with it. Paused, or before a step is measured, it is `UPLOAD_FLOOR` (32 MiB), which spreads
only a real burst. One nothing wants any more is dropped instead of uploaded.
A frame needed **now** never waits its turn: `stage` / `stage_region` take it out of the queue
(`take_queued`), `render_ahead` doesn't render a queued one again, and `step_ready` counts it
as ready. Uploaded bytes are counted on every path (`uploaded_now` / `uploaded_last`).
`uploads_of_frames_rendered_ahead_are_rationed` pins the cap, the queue-jumping (two panes
competing for a one-frame budget) and the one-step pacing through a refill burst.

The debug window shows the result: how many playback steps had to wait for a frame after
they were due (`steps_waited` of `steps_committed`), and each shown pane's frames ready
ahead against the current depth — an empty queue means rendering is the limit, a full one
that the display is. `playback_renders_ahead_and_never_shows_a_stale_tone` pins both halves
(whole-image and adaptive), and `staged_textures_commit_reuse_and_trim_by_identity` the
texture bookkeeping.
