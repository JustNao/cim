//! Application state, wiring, and the egui update loop.
//!
//! `CimApp` is large, so its methods are grouped into sibling modules by
//! concern. Each opens its own `impl CimApp` block and pulls shared types and
//! free helpers in via `use super::*`:
//!
//! - [`decode`]    — background decode pool plumbing and texture upload
//! - [`input`]     — keyboard actions, playback, file drops
//! - [`canvas`]    — the central image area (grid / single / A-B) and overlays
//! - [`panels`]    — toolbar and the tool windows (manager, visualise, settings)
//! - [`export_ui`] — the export panel and plan building
//!
//! All shared types and free helpers live here so every sibling can reach them.

mod agent;
mod agent_measure;
mod canvas;
mod chat;
mod compute;
mod dai;
mod dai_filter;
mod dai_panel;
mod layers;
mod lifecycle;
mod measure;
mod native_window;
mod overlay;
mod pipette;
mod probe;
mod probes;
mod surface;
mod toggle;
pub use lifecycle::Preload;
mod util;
mod watch;

use rail::Tool;
use toggle::{toggle, Toggle};
use util::*;
mod decode;
mod dock;
use dock::{PanelKind, ShowPanel, Slot};
mod side_dock;
use side_dock::{Side, SideDrag};
mod export_ui;
pub mod headless;
mod help;
mod input;
mod notice;
mod panels;
mod plot_zoom;
mod plugin_layers;
mod plugin_measures;
mod preview;
mod profile;
mod profiles;
mod rail;
mod reorder;
mod roi;
mod theme;
mod times;
use theme::*;
mod widgets;
use widgets::*;
mod platform;
mod stats;
mod workers;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Id, Key, PointerButton, Pos2, Rect, Sense, Stroke,
    TextureHandle, TextureId, TextureOptions, Vec2,
};

// UI text lives in `locales/*.yml`, not in the source: reached through `t!`
// here and — via this module's `use super::*` — in every `app` submodule.
use rust_i18n::t;

use crate::cli;
use crate::curve::Curve;
use crate::decoder::Decoded;
use crate::export::{
    self, Encoder, ExportLayout, ExportPane, ExportPlan, ExportSource, GridCell, LabelAnchor,
    LabelBitmap, LabelStyle, SourceInput, TiffWriter,
};
use crate::media::{self, Media, Reduce, ZoneStats};
use crate::settings::{Action, Chord, Config, ContrastMode, ToneOptions, Trigger};
use crate::view::ViewTransform;
use export_ui::ExportRun;

const HEADER_H: f32 = 24.0;
const FOOTER_H: f32 = 20.0;
const HANDLE_HIT: f32 = 24.0; // px around the A/B divider that grabs it

/// Shortest right-drag (screen px, on the diagonal) that counts as selecting a
/// rectangle rather than a click; below it the export crop and the stats region
/// both treat the gesture as "clear". The profile line has its own threshold,
/// in image space.
const MIN_DRAG_PX: f32 = 4.0;
/// Frames a Global statistics clip has counted per job on the counts worker
/// (`drive_global_clips`): small enough that the clip follows as they land.
const COUNTS_BATCH: usize = 16;
/// The longest view command the View command window shows (characters); past
/// it the window warns instead, while Copy still copies the whole line. cmd.exe's
/// line limit, the shortest of the shells it may be pasted into.
const VIEWCMD_SHOW_MAX: usize = 8191;
/// How long a DAI lookup runs before the toolbar says it is loading: most
/// finish (often finding nothing) in milliseconds, and a note on every open
/// would only flash.
const DAI_NOTE_DELAY: f64 = 0.3;
/// How often to repaint while background work is pending (and we're not
/// playing): enough to pick up landed results, far below monitor rate so we
/// don't busy-spin — the dominant idle cost over VNC. ~30 fps.
const DECODE_POLL: std::time::Duration = std::time::Duration::from_millis(33);
/// How long the view must hold still after a drag's pan before an operator
/// pane renders the region it shows (s): mid-drag, each would be stale
/// before it landed, and the cores it took are the drawing's.
const PAN_SETTLE: f64 = 0.12;

/// Renders producing at least this many **output texels** run their plain LUT
/// **off-thread** (on the pane's render worker) instead of synchronously in
/// `stage` / `render_region`: a large LUT render is tens of milliseconds, and
/// doing it on the UI thread blocks that whole update — a visible hitch
/// whenever playback steps while the user is interacting. Below this, the
/// synchronous render is cheaper than the worker round-trip. ~1 MP.
const ASYNC_RENDER_PIXELS: usize = 1 << 20;
/// The texture data uploaded per update before frames rendered ahead of
/// playback wait for a later update (see `CimApp::upload_budget`).
const UPLOAD_FLOOR: usize = 32 << 20;

/// How long a transient status notification (top toolbar, far right) stays up
/// before it auto-clears.
const STATUS_TTL: f64 = 10.0;

/// How long the config must stay unchanged before it's written to disk. Settings
/// have no Save button — every edit is persisted for you — so this debounce is
/// what keeps dragging a slider from writing the JSON on every frame; the write
/// happens once, shortly after the value settles. See `autosave_config`.
const CONFIG_AUTOSAVE_DEBOUNCE: f64 = 0.5;

/// How often a **watched** pane's source file(s) are signed for changes (also the
/// idle wake-up interval while any pane is watching). Kept moderate to stay
/// friendly to the paced-repaint model over VNC while still feeling reactive; the
/// actual pixels don't change on a quiet wake, so a delta-based remote framebuffer
/// sends ~nothing. `poll_watches` enforces it as a real rate limit — repaints come
/// far faster than this while the user is interacting.
const WATCH_POLL: std::time::Duration = std::time::Duration::from_millis(200);

/// Ceiling on the per-pane signing interval, which backs off with the number of
/// files a source has (`CimApp::watch_interval`). Signing costs one `stat` per
/// file, so the *cheap* metadata path is the expensive one for a long numbered
/// run — 500 files at `WATCH_POLL` is 2500 filesystem calls a second aimed at a
/// shared network server. Backing off keeps the call *rate* roughly flat instead
/// of scaling with the run length, while this cap keeps auto-reload reactive
/// enough to still feel like a watch.
const WATCH_POLL_MAX: std::time::Duration = std::time::Duration::from_millis(2000);

/// A watched file's contents must stay unchanged for this long after a change
/// before it's reloaded — a debounce so a file still being written externally
/// (e.g. overwritten frame-by-frame) isn't read half-finished. Each further
/// change resets the timer, so a burst of writes reloads once, after it stops.
const WATCH_DEBOUNCE: f64 = 0.25;

/// Identity of a source's on-disk contents for change detection — computed on the
/// watcher thread; see [`crate::watcher::sign_paths`].
use crate::watcher::FileSig;

/// Ceiling on the playback rate offered by the frame bar's fps slider.
///
/// Playback is gated by the lock-step commit, not by this — a sequence whose
/// frames can't be decoded and rendered that fast simply runs slower — so the
/// cap is only there to bound the slider. It is well above any real frame rate
/// because the transport doubles as a *skim* control: with a fast-forward stride
/// or a fully resident sequence, running far past display rate is the point.
const MAX_PLAY_FPS: f32 = 160.0;

/// The longest update interval playback compensates by skipping frames
/// (`advance_playback`): enough for a slow display or VNC session (≥10 Hz) to
/// keep the requested rate, short enough that a real stall doesn't leap ahead.
const MAX_SKIP_SECS: f32 = 0.1;

/// Shortest interval `update` will ask to be woken after while playing — the
/// repaint-pacing floor behind [`MAX_PLAY_FPS`], with headroom so the cap is set
/// by the slider rather than silently by this.
const MIN_PLAY_WAIT: f32 = 1.0 / (MAX_PLAY_FPS * 1.5);

/// How many frames ahead of the shown one playback pre-decodes for each on-screen
/// pane at least (`prefetch_playback`), so decode overlaps display.
const PLAY_PREFETCH: usize = 3;

/// How long the cursor must rest on a **non-resident** frame before the timeline
/// hover preview decodes it. A frame already in memory previews with no delay at
/// all; a cold one costs a real read (~150 ms for one page on a shared mount),
/// and sweeping the scrubber crosses hundreds of frames, so it is only fetched
/// once the user has actually stopped on it. See [`preview`].
const PREVIEW_DWELL: f64 = 0.2;
/// Vertical gap between the hover preview's box and the top of the scrubber.
/// Non-zero so the box never touches the track it is describing — overlapping it
/// would steal the pointer's hover and blink the preview away (see `preview`).
const PREVIEW_GAP: f32 = 8.0;
/// How far outside the scrubber's own rect the pointer still counts as hovering
/// the track, for the preview only (never for seeking). The bar is thin and the
/// cursor slides along it, so an exact hit test blinked the preview off on the
/// smallest vertical drift. See `draw_scrubber`.
const PREVIEW_SLACK: f32 = 8.0;

/// The least a frontier is kept discovered past the shown frame while playing,
/// in strides (`ensure_lookahead`; the header walk itself goes about a second
/// ahead, `walk_lookahead`).
const FRONTIER_PROBES: usize = 8;

/// Opening more sequences than this at once triggers a resource-warning
/// confirmation (heavy CPU / memory, worst over VNC on a shared machine).
const SEQ_WARN_LIMIT: usize = 8;

/// Screen-space grab radius (px) for the profile line's endpoints / body.
const LINE_HANDLE: f32 = 8.0;

/// The zone histograms last drawn whole: their axis, and each media's bins.
type HeldZonePlot = (crate::histo::ZoneAxis, Vec<(u32, usize, Vec<u64>)>);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Grid,
    Single,
    Ab,
}

/// Where a cached texture's pixels live.
///
/// The two arms are the two render backends, not two kinds of image: a texture
/// holds the same bytes either way (the GPU tone map is pinned to the CPU
/// render's output — see `crate::gpu`), it just may never have passed through
/// system memory. Overlays and every CPU render are `Managed`.
enum TexImage {
    /// Uploaded through egui from a CPU-rendered buffer.
    Managed(TextureHandle),
    /// Written by the GPU tone map straight into a texture egui samples. Boxed
    /// because it is an order of magnitude larger than a texture handle, and
    /// every CPU-rendered pane would otherwise carry that much dead space.
    Native(Box<crate::gpu::GpuTex>),
}

impl TexImage {
    fn id(&self) -> TextureId {
        match self {
            TexImage::Managed(h) => h.id(),
            TexImage::Native(g) => g.id(),
        }
    }
}

struct CachedTex {
    image: TexImage,
    shown: usize, // frame index currently uploaded
    /// Native pixel size of the frame this texture shows (**not** the rendered
    /// texel count, which decimates at `step > 1`). Drawing/readout size the pane
    /// from the committed texture via `disp_size`, so the geometry holds the last
    /// committed frame's size until the next frame commits — a page whose size
    /// differs (sequences vary) never flashes at the page-0 fallback size while it
    /// decodes.
    size: [usize; 2],
    /// Tone signature the texture was rendered with (`CimApp::tone_sig`); with
    /// `shown` it tells a still-current texture from a stale one. The overlay
    /// texture doesn't tone-map, so it leaves this at 0.
    sig: u64,
    /// Nearest-decimation factor this texture was rendered at (`CimApp::want_step`
    /// / `stage_step`): 1 = full resolution, ≥2 = every N-th source pixel for a
    /// minified pane. Part of the texture's identity alongside `(shown, sig)` so a
    /// zoom change that alters it re-renders and re-commits. Heavy (proprietary
    /// operator) renders and overlays always use 1.
    step: usize,
    /// The update (`CimApp::clock`) this texture left the screen, `0` if it
    /// never was on it — when it may be written into again
    /// ([`TEXTURE_REUSE_AFTER`]).
    retired: u64,
}

/// How many updates a texture must have been off screen before its handle is
/// written into again; until then a new texture is allocated instead.
///
/// A driver may still be using a texture it drew a frame or two ago — it
/// queues frames ahead of the display, and a VNC server reads the last one
/// back. A write into it then **waits** for that use to finish: measured as a
/// paint of ~12 ms after an upload of barely 2 MiB, against ~4 ms after none.
/// (The write itself updates the storage in place: `decode::write_texture`.) Three updates
/// covers the deepest queue a driver keeps by default. Freeing a texture
/// still in use is not a problem — the driver defers it — so allocating
/// fresh is always safe, only a little more work than reuse.
const TEXTURE_REUSE_AFTER: u64 = 3;

/// A base texture's identity besides its handle: the frame it shows, the tone
/// signature it was rendered with (`CimApp::tone_sig`) and its decimation step
/// (`CimApp::want_step`). Staging, the render queue and the commit all compare
/// textures by this, so they can't disagree about which one is which.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct TexKey {
    pub frame: usize,
    pub sig: u64,
    pub step: usize,
}

impl CachedTex {
    fn key(&self) -> TexKey {
        TexKey {
            frame: self.shown,
            sig: self.sig,
            step: self.step,
        }
    }
}

/// How many textures a pane keeps beyond the ones it wants, to write the next
/// renders into instead of allocating: the frames last taken off screen, as
/// they age past [`TEXTURE_REUSE_AFTER`] — a rotation, one in and one out per
/// playback step.
const SPARE_TEXTURES: usize = TEXTURE_REUSE_AFTER as usize;
/// …within this many bytes per pane, so a huge image doesn't keep three
/// spare copies; past it a pane allocates a fresh texture each frame.
const SPARE_BYTES: usize = 64 << 20;

/// A pane's display textures: the committed `front` that drawing reads, and the
/// `staged` ones rendered but not shown yet — the frame `refresh_textures` is
/// staging toward and, while playing, the frames rendered ahead of it
/// (`render_ahead`). The lock-step commit (`refresh_textures`) moves the wanted
/// one to `front` only once every on-screen pane has its own, so they all flip
/// together; the spent front goes back among the staged, where the next render
/// writes into its handle (no per-frame allocation).
#[derive(Default)]
struct PaneTex {
    front: Option<CachedTex>,
    staged: Vec<CachedTex>,
    /// What this pane wants: the frame it is staging toward, then the ones
    /// rendered ahead — as of the last update (`want`), and as restated so far
    /// in this one (`wanting`, which `trim` makes the new `want`). A staged
    /// texture in neither is spare: written over by the next render, or
    /// dropped. Both count so that nothing staged early in an update can take
    /// the texture of a frame only re-wanted later in it.
    want: Vec<TexKey>,
    wanting: Vec<TexKey>,
    /// Cached value→display table for this pane's synchronous LUT render, reused
    /// across frames so a fixed-tone playback run doesn't rebuild the 64 Ki-entry
    /// table each frame (per-pane, since each pane's `(lo,hi)` is its own).
    lut: crate::media::ToneLut,
}

impl PaneTex {
    /// Whether a texture of identity `key` is on screen or staged.
    fn has(&self, key: TexKey) -> bool {
        self.front.as_ref().is_some_and(|t| t.key() == key)
            || self.staged.iter().any(|t| t.key() == key)
    }

    /// Commit the staged texture of identity `key` if `front` isn't already
    /// showing it, putting the spent front back among the staged for reuse —
    /// stamped with `clock`, the update it left the screen.
    fn commit(&mut self, key: TexKey, clock: u64) {
        if self.front.as_ref().is_some_and(|t| t.key() == key) {
            return;
        }
        if let Some(at) = self.staged.iter().position(|t| t.key() == key) {
            let t = self.staged.swap_remove(at);
            if let Some(mut old) = self.front.replace(t) {
                old.retired = clock;
                self.staged.push(old);
            }
        }
    }

    /// The staged texture nothing wants that has been off screen longest, to
    /// render into (its handle reused) — only one never shown, or retired at
    /// least [`TEXTURE_REUSE_AFTER`] updates before `clock`, so the write
    /// never waits on the driver. `None` otherwise: the caller allocates.
    fn spare(&mut self, clock: u64) -> Option<CachedTex> {
        let wanted = |k: &TexKey| self.want.contains(k) || self.wanting.contains(k);
        let at = self
            .staged
            .iter()
            .enumerate()
            .filter(|(_, t)| !wanted(&t.key()))
            .filter(|(_, t)| t.retired == 0 || t.retired + TEXTURE_REUSE_AFTER <= clock)
            .min_by_key(|(_, t)| t.retired)?
            .0;
        Some(self.staged.swap_remove(at))
    }

    /// Stage a rendered texture. One of the same identity (a re-render) is
    /// replaced rather than kept twice.
    fn put(&mut self, t: CachedTex) {
        self.staged.retain(|s| s.key() != t.key());
        self.staged.push(t);
    }

    /// End the update's restatement of what is wanted, and drop staged
    /// textures nothing wants, keeping the most recently retired
    /// [`SPARE_TEXTURES`] (within [`SPARE_BYTES`], always at least one) to
    /// render into as they age — what bounds a pane's texture memory once
    /// playback stops or its tone changes.
    fn trim(&mut self) {
        self.want = std::mem::take(&mut self.wanting);
        let want = &self.want;
        let (wanted, mut spare): (Vec<_>, Vec<_>) = std::mem::take(&mut self.staged)
            .into_iter()
            .partition(|t| want.contains(&t.key()));
        // Newest first: the ones still too recently drawn to reuse, which
        // become the next ones that can be.
        spare.sort_by_key(|t| std::cmp::Reverse(t.retired));
        let mut bytes = 0;
        let mut kept = 0;
        spare.retain(|t| {
            let [w, h] = decode::decimated_size(t.size, t.step);
            bytes += w * h * 4;
            kept += 1;
            kept == 1 || (kept <= SPARE_TEXTURES && bytes <= SPARE_BYTES)
        });
        self.staged = wanted;
        self.staged.extend(spare);
    }

    /// How many wanted textures are staged — rendered and not yet shown: the
    /// frames this pane has ready ahead of playback (the debug window shows
    /// it). The one on screen is `front`, never among them.
    fn ready_ahead(&self) -> usize {
        self.want
            .iter()
            .filter(|&&k| self.staged.iter().any(|t| t.key() == k))
            .count()
    }

    /// The texture handle to draw: the committed `front`, or — only until the
    /// first commit lands — a freshly staged one, so a pane isn't blank while
    /// its siblings still render.
    fn id(&self) -> Option<TextureId> {
        self.front
            .as_ref()
            .or(self.staged.first())
            .map(|t| t.image.id())
    }

    /// Drop every texture, so the frame re-renders from fresh data (reload,
    /// recompute, newly loaded operator library).
    fn clear(&mut self) {
        self.front = None;
        self.staged.clear();
    }
}

/// The GPU display path's live state, present only when this run resolved to GPU
/// mode — that is, when eframe was asked for (and got) the wgpu renderer. In CPU
/// mode, and on any machine without a usable adapter, this is `None` and nothing
/// below is ever reached; see [`crate::gpu`].
struct GpuState {
    ctx: std::sync::Arc<crate::gpu::GpuContext>,
    mapper: crate::gpu::GpuToneMapper,
    /// eframe's own render state: the device the tone map shares, and the
    /// registry a toned texture is published to so egui can sample it.
    rs: eframe::egui_wgpu::RenderState,
}

impl GpuState {
    /// Wrap the device eframe created, or `None` when this run is on glow —
    /// which is CPU mode, and also what eframe falls back to if the wgpu
    /// renderer it was asked for could not start.
    fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        let rs = cc.wgpu_render_state.as_ref()?.clone();
        let ctx = crate::gpu::GpuContext::from_render_state(&rs);
        let mapper = crate::gpu::GpuToneMapper::new(&ctx);
        crate::debug::log(&format!("gpu: display path on {}", ctx.describe()));
        Some(Self { ctx, mapper, rs })
    }

    /// Drop pane `id`'s uploaded display table, on close or reload. Resident
    /// *frames* are keyed by frame rather than by pane (they are shared between
    /// panes showing the same image), so those are left to the LRU.
    fn forget_pane(&mut self, id: u64) {
        self.mapper.forget_pane(id);
    }

    /// The adapter this is running on, for the Settings readout.
    fn describe(&self) -> String {
        self.ctx.describe()
    }

    /// Tone `frame` for pane `pane_id` into `slot`, as a texture egui samples
    /// directly — the pixels are never read back.
    ///
    /// The slot's existing GPU texture is reused whenever it is the right size,
    /// so a playback run through same-sized pages neither reallocates it nor
    /// re-registers its id; only a size change (or a slot holding a CPU-uploaded
    /// texture) builds a new one.
    fn tone_into(
        &mut self,
        pane_id: u64,
        frame: &media::FrameData,
        tone: crate::gpu::Tone,
        slot: &mut Option<CachedTex>,
        shown: usize,
        sig: u64,
    ) -> Result<(), crate::gpu::GpuError> {
        let size = frame.size;
        let mut tex = match slot.take() {
            Some(CachedTex {
                image: TexImage::Native(g),
                ..
            }) if g.size() == size => g,
            _ => Box::new(crate::gpu::GpuTex::new(&self.rs, &self.ctx, size)?),
        };
        // Disjoint borrows of the output buffer and its texture: the tone map
        // writes the first and copies it into the second in one submission.
        let crate::gpu::GpuTex { out, tex: t, .. } = &mut *tex;
        let done = self
            .mapper
            .tone(&self.ctx, pane_id, frame, tone, out, Some(&*t));
        // A failure leaves the slot empty on purpose: the caller falls through to
        // the CPU render, which fills it with a managed texture this same update.
        done?;
        *slot = Some(CachedTex {
            image: TexImage::Native(tex),
            shown,
            size,
            sig,
            // Never decimated — the GPU path only ever renders full resolution.
            step: 1,
            retired: 0,
        });
        Ok(())
    }
}

/// A single-channel media from another pane (a boolean mask or a grayscale
/// image/sequence), tinted and drawn over a pane. Config only (no texture), so it
/// can be shared across tone-synced panes; the tinted texture is cached
/// separately per pane in `Pane.overlay_tex`. The source must match the target's
/// pixel size (enforced when selected, §9).
#[derive(Clone, Copy, PartialEq)]
pub(super) struct OverlaySpec {
    src_id: u64, // stable id of the pane supplying the overlay
    color: Color32,
    opacity: f32, // 0..1
    /// Drawn at all — the panel's eye toggle / `Action::ToggleOverlay`. A hidden
    /// overlay keeps its source and tint, so showing it again restores it.
    shown: bool,
}

/// An editable line drawn over the images with **shift + right-drag**, stored in
/// IMAGE space (like `stats_region`) so it replicates on every pane and can be
/// moved from any of them. Each media's pixel intensities sampled along it are
/// plotted in the **Line profile** tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LineProfile {
    a: Pos2, // image-space endpoints
    b: Pos2,
}

/// Which part of the profile line a shift+right drag is manipulating.
#[derive(Clone, Copy, PartialEq)]
enum LineGrab {
    Start,     // dragging endpoint A
    End,       // dragging endpoint B
    Body,      // translating the whole line
    New(Pos2), // drawing a fresh line (A pinned at the given image-space anchor)
}

/// The **Visualization** sync group: the tone settings a `sync_tone` pane takes
/// from the shared set instead of its own.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) struct Visual {
    /// Linear, Colormap, or a proprietary operator tone (LUT_ALPHA / Boost).
    contrast: ContrastMode,
    /// Per-mode options (clip percentile, palette, …).
    tone: ToneOptions,
    /// Proprietary DETAILS_ENHANCED detail enhancement.
    details: bool,
    overlay: Option<OverlaySpec>,
}

/// Cached level histogram of a pane's current frame (Transformations panel
/// and LUT editor). `data` is `None` when the frame has no finite sample.
struct HistCache {
    key: u64, // the decoded frame's `uid` this was computed for
    data: Option<std::sync::Arc<crate::histo::LevelHist>>,
    /// The 8-bit output histogram through the last curve asked for (the LUT
    /// editor's), keyed on that curve.
    output: std::cell::Cell<Option<(Curve, [u64; 256])>>,
}

/// Cached statistics for a pane's current view of the shared stats region
/// (the zone chip and the Zone statistics table), keyed on the frame and the
/// pixels the zone *as shown* covers — the live edit while one is dragged.
/// `data` is `None` when the zone covers no finite level of the frame
/// (outside it, or all NaN): no chip, no row.
struct RegionStatsCache {
    key: stats::ZoneKey, // (frame uid, pixels)
    data: Option<ZoneStats>,
}

/// A pane's zone levels binned on the Zone statistics plot's shared axis —
/// computed only while that panel is open.
struct ZoneHistCache {
    key: stats::ZoneHistKey, // (frame uid, pixels, axis)
    bins: Vec<u64>,
}

/// In-progress stats-region right-drag: anchor / current screen positions, the
/// pane it started on, and that pane's coordinate area (for screen↔image
/// mapping). Committed to the image-space `stats_region` on release.
struct RegionSel {
    start: Option<Pos2>,
    now: Option<Pos2>,
    pane: Option<usize>,
    area: Rect,
    /// The button it is drawn with: the right one, or the left with the Zone
    /// tool.
    button: PointerButton,
}

impl Default for RegionSel {
    fn default() -> Self {
        Self {
            start: None,
            now: None,
            pane: None,
            area: Rect::NOTHING,
            button: PointerButton::Secondary,
        }
    }
}

/// In-progress profile-line shift+right-drag: which part is moving, the pane it
/// started on, that pane's coordinate area (for screen↔image mapping), and the
/// last image-space pointer (used to translate the body by its delta).
struct LineSel {
    grab: Option<LineGrab>,
    pane: Option<usize>,
    area: Rect,
    last: Option<Pos2>,
    /// The button it is drawn with: the right one, or the left with the Line
    /// tool.
    button: PointerButton,
}

impl Default for LineSel {
    fn default() -> Self {
        Self {
            grab: None,
            pane: None,
            area: Rect::NOTHING,
            last: None,
            button: PointerButton::Secondary,
        }
    }
}

/// The live edit of an image-space region (the export crop or the stats
/// region) on the canvas — see `canvas/region_edit.rs`.
#[derive(Default)]
struct RegionEdit {
    /// The region while it is being resized or moved: drawn instead of the
    /// committed one, and committed on release (so the tone bounds that key on
    /// it re-render once, not every frame of the drag).
    resize: Option<Rect>,
    /// While the region is being moved (left-drag inside it): the grab point's
    /// offset from the region's top-left corner, in image pixels.
    grab: Option<Vec2>,
    /// The size box is drawn once per pass, on the first pane showing the
    /// region; reset at the start of `draw_central`.
    box_drawn: bool,
}

/// The export panel's state: output settings (those kept across runs —
/// compression, fps, the label toggle and style — live in `Config::export`), the
/// in-image region selection
/// (a right-drag while the panel forces Single), and the running encode job.
/// Decoupled from the composited [`crate::export::ExportPlan`], which is a
/// self-contained snapshot handed to the worker thread.
struct Export {
    show: bool,
    /// How much larger than on screen the layers' marks and tags are drawn
    /// (`export_layers`): 1, but in an agent's capture smaller than the view.
    mark_scale: f32,
    mode: Mode,
    /// Selected export crop in IMAGE space (pixels of the compared images).
    /// Chosen in Single view; applied to every pane of the comparison. None =
    /// whole image / whole view.
    region: Option<Rect>,
    /// Inclusive (start, end) timeline range to export; None = start to finish.
    range: Option<(usize, usize)>,
    selecting: bool,
    sel_start: Option<Pos2>,
    /// Live screen-space rubber band while dragging out a region.
    sel_rect: Option<Rect>,
    /// Mode to restore once region selection (forced Single) ends.
    pre_select_mode: Option<Mode>,
    /// In-progress move / resize of `region` (see [`RegionEdit`]).
    edit: RegionEdit,
    /// The Global / Local LUT switch beside the crop's size box: when on, every
    /// non-full-range pane's tone is computed over the crop while the Export
    /// panel is open (`tone_region`); off (the default), over the whole image.
    local: bool,
    out_height: u32,
    /// Output file name, saved in the current working directory. The user
    /// edits just the name — no save dialog / folder picker.
    name: String,
    run: Option<ExportRun>,
    cancel: bool,
    status: String,
    /// Which media the panel's label preview shows (pane id); falls back to the
    /// first exported pane when it's gone.
    label_preview: Option<u64>,
    /// Whether the last export wrote its file (the windowless run's exit code).
    ok: bool,
    /// Layout and name were set by a command line (`apply_export_args`), so
    /// opening the panel keeps them instead of defaulting them to the view.
    primed: bool,
}

impl Default for Export {
    fn default() -> Self {
        Self {
            show: false,
            mark_scale: 1.0,
            mode: Mode::Grid,
            region: None,
            range: None,
            selecting: false,
            sel_start: None,
            sel_rect: None,
            pre_select_mode: None,
            edit: RegionEdit::default(),
            local: false,
            out_height: 720,
            name: "comparison.mp4".into(),
            run: None,
            cancel: false,
            status: String::new(),
            label_preview: None,
            ok: false,
            primed: false,
        }
    }
}

/// Timeline hover-preview state (see [`preview`]).
#[derive(Default)]
struct Preview {
    /// The timeline index under the cursor and the screen point to anchor the
    /// box above — recorded by `draw_scrubber` each frame, cleared by `tick`
    /// after `drive_preview` has read it, so it is `None` whenever the pointer
    /// is off the track (or the frame bar isn't drawn at all).
    hover: Option<(usize, Pos2)>,
    /// The `(pane, frame)` the dwell is currently timing, and when it started.
    /// Moving to another frame restarts it.
    at: Option<(usize, usize)>,
    since: f64,
    /// The one cold-frame decode a preview is allowed to have outstanding,
    /// `(pane id, frame)`. Superseded rather than cancelled — the decode pool has
    /// no cancellation — so a stale one simply stops being waited on.
    decoding: Option<(u64, usize)>,
    /// Thumbnail renders queued but not yet landed, so a job isn't sent twice
    /// while the cursor rests on the same frame.
    inflight: HashSet<crate::thumbs::ThumbKey>,
    /// Height the box measured last time it was painted, used to place the next
    /// one **fully above** the scrubber: a box covering the track would take the
    /// pointer's hover off it and flicker (see `draw_preview`).
    box_h: f32,
}

/// Playback transport state for the control sequence.
struct Playback {
    playing: bool,
    /// Loop the sequence when playback reaches the end (on by default). When
    /// off, playback stops on the last frame instead of wrapping.
    loop_playback: bool,
    /// Inclusive frame sub-range to loop over on the control sequence; `None`
    /// loops the whole (discovered) sequence. Set by dragging the timeline
    /// brackets, reset to full by the loop-range button.
    loop_range: Option<(usize, usize)>,
    /// Which loop bracket the pointer is dragging: `Some(true)` = start (left),
    /// `Some(false)` = end (right); `None` = not dragging a bracket.
    loop_drag: Option<bool>,
    fps: f32,
    accum: f32,
    /// `ctx.input(|i| i.time)` at the last `advance_playback` tick, for a
    /// wall-clock dt. egui's `stable_dt` is unusable here: it substitutes a fixed
    /// `predicted_dt` (1/60 s) for the real elapsed time on every frame woken by
    /// a *delayed* repaint request — which is all of paced playback (§13).
    /// `None` while paused, so resuming starts timing afresh.
    last_tick: Option<f64>,
    /// Fast-forward stride (≥1, default 1): decode only 1 of every `fast_forward`
    /// frames; the `fast_forward - 1` between are skimmed by a metadata-only header
    /// probe (never decoded), to skim a huge sequence quickly. Affects **both**
    /// "Load all" (`drive_eager`) and **playback** (`advance_playback` steps by
    /// `fast_forward`; `prefetch_playback` / `ensure_lookahead` skim to match).
    /// `1` = decode every frame (no skimming). The **user's** value: it applies
    /// only while `step_on` — read the stride through [`Playback::stride`].
    fast_forward: usize,
    /// The Step toggle: `fast_forward` applies while on, else every frame
    /// (stride 1), so a stride can be switched on and off without retyping it.
    step_on: bool,
    /// Play backward: each step goes `stride` frames back, wrapping (or
    /// stopping) at the window's start.
    reverse: bool,
    /// During playback, the candidate next shared frame being pre-rendered while
    /// the panes still show `shared_frame`. The timeline only advances to it once
    /// **every** on-screen pane has that frame ready (`refresh_textures` commits
    /// the swap and applies it), so the frame counter never runs ahead of the
    /// image and all panes flip in step. `None` when idle / paused / seeking.
    prefetch: Option<usize>,
    /// How many playback steps `prefetch` stands for: more than one when the
    /// display can't keep up and frames are skipped (`advance_playback`), so the
    /// Hz readout counts the rate the sequence plays at, not just the commits.
    prefetch_steps: usize,
    /// Average steps one presented frame spans (EMA of `present_secs × fps`,
    /// at least 1): about 1 while the display keeps up with `fps`, more when
    /// frames are skipped. `render_ahead` renders frames this far apart, so it
    /// renders the ones that will be shown.
    steps_per_commit: f32,
    /// The last update held the current frame for a rendered one a step
    /// further (`advance_playback`); the next never holds again.
    held: bool,
    /// The time between updates whose frame didn't wait (EMA, seconds): how
    /// long one presented frame stays on screen — the display's refresh, or
    /// whatever the update rate settles at. What one commit may cover
    /// (`advance_playback`).
    present_secs: f32,
    /// The step in `prefetch` had to wait for a render or decode after it was
    /// due (the debug window counts these).
    waited: bool,
    /// The rate new frames actually reach the screen, for the frame bar's Hz
    /// readout — against `fps`, the rate asked for.
    shown: ShownRate,
}

impl Playback {
    /// Frames per step: the user's `fast_forward` while the Step toggle is on,
    /// else 1.
    fn stride(&self) -> usize {
        if self.step_on {
            self.fast_forward.max(1)
        } else {
            1
        }
    }
}

/// Measures how many **new** frames the lock-step commit puts on screen per
/// second (`refresh_textures` notes each commit). Over the last second, so it
/// follows a slowdown quickly and falls to zero within a second of stopping.
#[derive(Default)]
struct ShownRate {
    /// The frame the last commit showed, so a re-render of the same frame (a
    /// tone change, a pan) doesn't count.
    last: Option<usize>,
    /// When each new frame landed, within the window, and how many playback
    /// steps it advanced (more than one when skipping to keep the rate).
    times: VecDeque<(f64, usize)>,
}

impl ShownRate {
    const WINDOW: f64 = 1.0;

    /// A commit put `frame` on screen at `now`, `steps` playback steps on.
    fn note(&mut self, frame: usize, steps: usize, now: f64) {
        if self.last != Some(frame) {
            self.last = Some(frame);
            self.times.push_back((now, steps.max(1)));
        }
        self.trim(now);
    }

    fn trim(&mut self, now: f64) {
        while self
            .times
            .front()
            .is_some_and(|&(t, _)| now - t > Self::WINDOW)
        {
            self.times.pop_front();
        }
    }

    /// Playback steps per second over the window at `now`: the steps taken
    /// between the first and last frames that landed in it, over the time
    /// between them (not a bare count, which only moves in whole steps); zero
    /// with fewer than two frames.
    fn hz(&mut self, now: f64) -> f32 {
        self.trim(now);
        match (self.times.front(), self.times.back()) {
            (Some(&(a, _)), Some(&(b, _))) if b > a => {
                let steps: usize = self.times.iter().skip(1).map(|&(_, n)| n).sum();
                (steps as f64 / (b - a)) as f32
            }
            _ => 0.0,
        }
    }
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            playing: false,
            loop_playback: true,
            loop_range: None,
            loop_drag: None,
            fps: 25.0,
            accum: 0.0,
            last_tick: None,
            fast_forward: 10,
            step_on: false,
            reverse: false,
            prefetch: None,
            prefetch_steps: 1,
            steps_per_commit: 1.0,
            held: false,
            present_secs: 0.0,
            waited: false,
            shown: ShownRate::default(),
        }
    }
}

/// The transient toolbar notification and its auto-expiry bookkeeping. `set`
/// posts a message; `tick` (once per update) stamps a fresh message's time and
/// clears it after the TTL, so every post gets the timeout for free.
#[derive(Default)]
struct StatusLine {
    text: String,
    /// Last value `tick` saw, to detect a fresh message without a separate flag.
    shadow: String,
    at: f64,
    /// Set by [`Self::set_load`]: this message is a bulk-load note, so
    /// `poll_decoding_all` may clear it when the load finishes. A marker rather
    /// than matching on the text — the text is translated, so comparing it would
    /// silently stop matching in another language.
    load_note: bool,
}

impl StatusLine {
    fn set(&mut self, msg: impl Into<String>) {
        self.text = msg.into();
        self.load_note = false;
    }
    /// Post a bulk-load note (see [`Self::load_note`]).
    fn set_load(&mut self, msg: impl Into<String>) {
        self.text = msg.into();
        self.load_note = true;
    }
    /// Whether the message showing is one of ours to clear when a load ends.
    fn is_load_note(&self) -> bool {
        self.load_note && !self.text.is_empty()
    }
    fn text(&self) -> &str {
        &self.text
    }
    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    fn clear(&mut self) {
        self.text.clear();
        self.shadow.clear();
        self.load_note = false;
    }
    /// Note a fresh message (stamp `at`) and expire after `ttl`. Returns the
    /// seconds still to show (so the caller can schedule a wake-up), or `None`
    /// when nothing is showing.
    fn tick(&mut self, now: f64, ttl: f64) -> Option<f64> {
        if self.text != self.shadow {
            self.shadow = self.text.clone();
            self.at = now;
        }
        if self.text.is_empty() {
            return None;
        }
        let remaining = ttl - (now - self.at);
        if remaining <= 0.0 {
            self.clear();
            None
        } else {
            Some(remaining)
        }
    }
}

/// A pane-lifecycle action queued during the draw and applied afterwards, since
/// a button handler can't grow / shrink `panes` while it's being iterated.
enum Deferred {
    /// Remove the pane at this vec index (header ✕ / manager).
    Remove(usize),
    /// Reload the pane at this vec index from disk (header Reload / `R`).
    Reload(usize),
    /// Reload every pane (`Ctrl+R` / manager).
    ReloadAll,
    /// Add a fresh, unconfigured Compute pane (toolbar "Compute").
    CreateCompute,
}

/// How a pane's media was opened, so it can be reloaded from disk and emitted
/// back into a replay command.
enum Source {
    /// A single file (still or multi-page TIFF), and how a TIFF was entered —
    /// the default, or at a known IFD offset from an offset token
    /// (`FILE,PAGE@OFFSET` / `FILE@OFFSET`), which reload and the view
    /// command keep.
    File(PathBuf, crate::media::TiffEntry),
    /// A numbered still sequence: the compact `PREFIX%0Xu SUFFIX,START,END` token
    /// it was opened from, plus the individual frame files.
    Sequence { token: String, files: Vec<PathBuf> },
    /// A computed image (Compute pane) — generated in memory from another pane's
    /// frames, not backed by a file. `reload` recomputes it.
    Computed,
}

/// One pane to create when committing an open batch — a loaded media, or a
/// Compute pane recreated from a view command. Kept in one ordered list so
/// panes are created in their original order (Compute sources reference other
/// panes by index, resolved after all panes exist); Compute items carry no
/// media, so they don't count toward the ">8 sequences" resource warning.
// The `Media` variant is far larger than `Compute`, but it's the common one and
// each item lives only briefly in the open batch, so boxing it (an allocation
// per opened pane) isn't worth it.
#[allow(clippy::large_enum_variant)]
enum OpenItem {
    Media(Media, Source),
    /// A replica of the media at pane index `.2` (`cli::Input::Mirror`): its
    /// own media, opened again, sharing that pane's decoding once wired.
    Mirror(Media, Source, usize),
    Compute {
        kind: Reduce,
        a: usize,
        b: Option<usize>,
        /// A Surface pane's options (see `cli::Input::Compute`).
        surface: Option<crate::surface::SurfaceOpts>,
        /// An FFT pane's view (see `cli::Input::Compute`).
        fft: crate::fft::FftView,
        /// A Divide pane's divisor (see `cli::Input::Compute`).
        div: media::Divisor,
    },
}

impl OpenItem {
    /// Whether this item opens a sequence (counts toward the resource warning);
    /// a Compute pane is a derived still, so never.
    fn is_sequence(&self) -> bool {
        matches!(self, OpenItem::Media(m, _) if m.is_sequence())
    }
}

/// A Compute pane: derives a single displayed image from other panes — a
/// mean/median/std reduction across one source's resident frames, or a per-pixel
/// add/subtract of two sources' current frames — with an inline Save. Its
/// result is itself a usable source, so Compute panes chain.
struct Compute {
    kind: Reduce,
    /// Stable id of the source pane (source A for the binary ops), if chosen.
    source_id: Option<u64>,
    /// Second source (B) for the binary ops; unused by the reductions.
    source_b: Option<u64>,
    /// False while the pane is still being configured (the in-pane form is
    /// shown); set once a compute succeeds, after which the result image shows
    /// (with just its status line top-left).
    computed: bool,
    /// The pane has been told to compute — by the form's **Compute** button or by
    /// a view command that replayed it — and so refreshes itself whenever its
    /// inputs change. Separate from `computed` (which only says a result exists)
    /// so a compute that *failed* still retries: a replayed pane whose source
    /// frames aren't resident yet, or one waiting on an upstream Compute pane in
    /// a chain, recomputes as soon as they land.
    armed: bool,
    /// Input signature at the last (attempted) compute, so the auto-refresh only
    /// recomputes when something actually changed. See `compute_sig`.
    last_sig: u64,
    /// An add/sub pane's generated sequence still has in-memory frames to fill
    /// (`drive_binary_compute`); a reduction reading it waits until it hasn't.
    filling: bool,
    /// What the fill last saw, when it finished without running out of time —
    /// `(render_gen, residency)` of A, B and the pane itself, plus its length.
    /// While nothing of that moves there is nothing new to compute, so the fill
    /// (a walk over the whole timeline) is skipped. See `drive_binary_compute`.
    fill_seen: Option<[u64; 7]>,
    /// Short result / error line shown in the controls.
    status: String,
    /// The Surface operation's options, camera and caches (`app/surface.rs`).
    /// Held by every Compute pane so the form keeps its Surface choices while
    /// the mode is switched back and forth; unused by the other operations.
    surface: Box<surface::SurfaceView>,
    /// What an FFT pane shows of the spectrum (its three buttons); kept, like
    /// `surface`, while the mode is switched back and forth.
    fft: crate::fft::FftView,
    /// What a Divide pane divides by (chosen in its form); kept likewise.
    div: media::Divisor,
}

impl Compute {
    /// The options its generated frames are made with.
    fn gen_opts(&self) -> media::GenOpts {
        media::GenOpts {
            fft: self.fft,
            div: self.div,
        }
    }
}

/// The page of a multi-page TIFF whose IFD offset the View command window's
/// *Add offsets* asks for (`Workers::page_offsets`).
#[derive(Clone, PartialEq)]
pub(super) struct OffsetAsk {
    path: PathBuf,
    /// The pane's own page 0 (`FILE@OFFSET`), which its page numbers count from.
    origin: Option<u64>,
    page: usize,
}

/// The View command window's two rewrites of the command (`draw_viewcmd`),
/// offered while the timeline is past frame 0. They change the command only,
/// never the view, and are dropped when the window closes.
#[derive(Default)]
pub(super) struct ViewCmdOpts {
    /// Leave `--frame` out, so the command opens at frame 0.
    from_zero: bool,
    /// Write each multi-page TIFF as an offset token pinned to the page it
    /// shows (`FILE,PAGE@OFFSET`, or `FILE@OFFSET` from frame 0).
    offsets: bool,
    /// Per pane id: the page asked for, and its offset once found (`None` while
    /// the walk is on its way).
    found: HashMap<u64, (OffsetAsk, Option<Result<u64, String>>)>,
}

/// How the view command starts (`CimApp::view_command_parts`): the window's
/// rewrites, resolved. The default is the plain command.
#[derive(Default)]
pub(super) struct CmdStart {
    /// Leave `--frame` out.
    from_zero: bool,
    /// Pane id -> (page, IFD offset) to write as an offset token.
    pinned: HashMap<u64, (usize, u64)>,
}

/// How a pane's tone window is found (`CimApp::own_window`): one curve for
/// every frame, or the frame's own bounds under a clip and region.
#[derive(Clone, Copy)]
pub(super) enum ToneWindow {
    /// A manual curve, or global statistics over the frames in memory.
    Fixed(Curve),
    /// `tone::frame_bounds(frame, clip, region)`, frame by frame.
    Frame {
        clip: crate::tone::Stretch,
        region: Option<media::Zone>,
    },
}

/// A centred modal note titled `⚠ title` with an OK button; true on the frame
/// it is dismissed.
fn notice(ctx: &egui::Context, title: &str, msg: &str) -> bool {
    let mut dismiss = false;
    egui::Window::new(title)
        .fade_in(false)
        .fade_out(false)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.add(egui::Label::new(msg).selectable(true));
            ui.add_space(8.0);
            ui.vertical_centered(|ui| dismiss = ui.button("OK").clicked());
        });
    dismiss
}

/// One opened media plus its per-pane view/timeline state.
struct Pane {
    id: u64,        // stable across reorder/close; matches background-decode results
    source: Source, // how to reload it / re-emit it in a replay command
    media: Media,
    /// The user's name for this pane (renamed from its header), used in place
    /// of the media's own name everywhere the pane is named (`pane_name`).
    /// Kept across reloads; `None` = the media's name.
    custom_name: Option<String>,
    /// The committed front texture plus the staged next one. See [`PaneTex`].
    tex: PaneTex,
    transform: ViewTransform, // used only when !sync_spatial
    frame: usize,             // used only when !sync_temporal
    sync_spatial: bool,
    sync_temporal: bool,
    /// Follow the shared **Visualization** Transformations (tone + options +
    /// details + overlay) instead of this pane's own — the "Visualization" sync
    /// group (media manager / Transformations panel).
    sync_tone: bool,
    /// Follow the shared **Geometry** Transformations (rotation) — the separate
    /// "Geometry" sync group, independent of `sync_tone`.
    sync_geometry: bool,
    visible: bool,
    /// This pane's own tone settings, used while `!sync_tone`.
    visual: Visual,
    /// The media manager's **Scale** toggle: show this media nearest-resampled
    /// to the **Control** media's size, so a same-ratio image of another
    /// resolution lines up with it pixel for pixel. Applied (and kept following
    /// the Control) by `sync_scales`; ignored on the Control pane itself.
    scale: bool,
    /// Display rotation in **degrees** (-180..180), about the image centre.
    /// Applied at draw time (the texture stays unrotated) and to the export;
    /// rides the Geometry sync (`sync_geometry`).
    rotation: f32,
    /// Display mirror `[horizontal, vertical]` about the image centre, applied
    /// before `rotation` (`canvas::Orient`). Like the rotation, applied at draw
    /// time and to the export, and rides the Geometry sync.
    flip: [bool; 2],
    /// This media's auxiliary per-image information (DAI, [`crate::dai`]), found
    /// beside its files in the background on open and reload. `None` = none
    /// found (or not yet).
    dai: Option<std::sync::Arc<crate::dai::Dai>>,
    /// The DAI files the user named for this media (`--dai N=PATH`), read
    /// instead of looking for one by name. Kept across reloads.
    dai_files: Vec<PathBuf>,
    /// Layer files named for this media (`--layer [N=]PATH`, §19),
    /// read in order into `layers`.
    layer_files: Vec<PathBuf>,
    /// The pane whose decoding this one shares (§19.5, `-r`): a **replica**
    /// of it — its own view, tone and layers over the same media, whose
    /// frames it takes from that pane's decodes (`CimApp::decode_owner`).
    /// Wired by id; `None` for a pane with media of its own, or once that
    /// pane is closed (it then decodes for itself).
    mirror_of: Option<u64>,
    /// The watch on the files `layer_files` read (§19 phase 4): their
    /// signature, re-read once a change settles (`on` unused: always watched).
    layer_watch: Watch,
    /// The layers read from `layer_files` (`CimApp::pump_layers`).
    layers: crate::layers::Done,
    /// The files of `layer_files` whose layer is hidden (the Layers
    /// panel's eye).
    layer_hidden: std::collections::BTreeSet<PathBuf>,
    /// The opacity (0 to 1) of the files of `layer_files` drawn below full
    /// opacity (the Layers panel's Opacity section).
    layer_alpha: std::collections::BTreeMap<PathBuf, f32>,
    /// An agent's layers' JSON documents (`agent:<name>` in `layer_files`,
    /// sent over the channel, §19.4), by path less its group.
    layer_inline: HashMap<PathBuf, std::sync::Arc<str>>,
    /// The Transformations panel's **with DAI** toggle: add the DAI's camera
    /// rotation (per frame) to the display rotation. On by default; only shown
    /// — and only effective — when the DAI carries one. Per pane, not part of
    /// the Geometry sync: the DAI belongs to the media, so a synced edit turns
    /// each pane *relative to its own* camera angle.
    dai_rotate: bool,
    /// The DAI column the camera rotation is read from, by name, as picked
    /// beside **with DAI** — `None`: the default (`proprietary.yaml`'s names).
    /// For this session only (not in the view command); read through
    /// `dai_column`, which falls back to the default when the DAI has no such
    /// column.
    dai_column: Option<String>,
    /// The DAI column each frame's time is read from (§20.7), as picked — `None`:
    /// a plugin's, else `proprietary.yaml`'s names.
    time_column: Option<String>,
    /// The unit of its numbers (`timeline::UNITS`), `None` as the column's.
    time_unit: Option<&'static str>,
    /// Added to this media's times, in seconds: what lines up two clocks.
    time_offset: f64,
    /// Cached tinted overlay texture for this pane (rebuilt when the effective
    /// overlay config or the mask's shown frame changes).
    overlay_tex: Option<CachedTex>,
    /// When set, this pane's tone bounds come from the shared stats region
    /// instead of the whole image (min/max, or 0.01% clip). Replicated to every
    /// pane by the "Tone ⟵ region" button.
    region_tone: bool,
    /// Cached statistics of each probe's zone on this pane's current frame,
    /// by probe number (Probe panel open only).
    probe_stats: HashMap<u32, RegionStatsCache>,
    /// Each probe's zone histogram on the Frame graph's axis (likewise).
    probe_hist: HashMap<u32, ZoneHistCache>,
    /// Cached histogram for this pane's current frame (Transformations popup).
    /// Per pane so multiple open popups don't thrash one shared cache.
    hist: Option<HistCache>,
    /// The bits the shown frame uses (`FrameData::bits_used`), keyed on the
    /// frame's `uid`, for the Transformations' Bits section — scanned once per
    /// frame while the section is open.
    bits_used: Option<(u64, Option<u16>)>,
    /// What each statistic was last asked of the stats worker for (a hash of
    /// its key), so the same one isn't queued again while it is on its way.
    stats_asked: HashMap<stats::Kind, u64>,
    /// The histogram's y scale: `Some(true)` log, `Some(false)` linear, `None`
    /// automatic (log when one bin holds most of the samples). View-only — it
    /// changes no pixel, so it neither syncs nor persists.
    hist_log: Option<bool>,
    /// Present iff this is a Compute pane (its media is a generated still).
    compute: Option<Compute>,
    /// Bumped whenever this pane's frame *data* is replaced in place without its
    /// frame index or tone changing — a Compute recompute. Folded into
    /// `tone_sig` so `stage` re-renders the new data into `pending` while the
    /// last committed `tex` keeps showing, so an auto-refreshing Compute pane
    /// never flashes black (or shows a stale frame) while the new one renders.
    render_gen: u64,
    /// Last decode error for this sequence, shown centred over the pane.
    error: Option<String>,
    /// Why this pane's image can't be made into a texture right now (too large
    /// for the backend's limit — see `stage`), shown like `error`. Kept apart
    /// from it deliberately: `stage` recomputes this every frame, so it clears
    /// itself the moment the pane can be drawn again (zoomed out, operators
    /// switched off), whereas `error` latches until a fresh frame decodes.
    tex_error: Option<String>,
    /// Background bulk-load mode for this pane (frame-bar / export buttons).
    eager: Eager,
    /// Auto-reload file-watch state (the "Auto-reload" header toggle). See [`Watch`].
    watch: Watch,
    /// Cached fast-path availability for this media: `None` = not yet measured
    /// (the frame bar measures lazily — a few tiny header reads, but still file
    /// I/O, so once per pane); `Some(Err(reason))` = why it can't (shown in the
    /// *Load offsets* hover, and hides the *Load offsets fast* button);
    /// `Some(Ok(()))` = a regular page stride was measured. Reset on reload (the
    /// file may have changed shape).
    fast_jump: Option<Result<(), String>>,
    /// Where the frame this pane last landed on after a reload sits in the file
    /// (see [`media::PageAnchor`]), so the **next** reload of an irregular TIFF
    /// jumps straight back to it — two header reads — instead of walking the
    /// chain again. `None` until a reload builds one, or after one stops
    /// validating.
    page_anchor: Option<media::PageAnchor>,
    /// The frames in memory's summed level counts, for a Global statistics
    /// clip (`drive_global_clips`); empty while the pane doesn't use one.
    global_counts: media::CountsSum,
    /// The media's `residency` the sum was last brought to.
    global_seen: Option<u64>,
    /// Pan-velocity estimate for this pane's view centre, biasing the adaptive
    /// render region toward where the view is heading (see [`roi::PanVel`]).
    pan_vel: roi::PanVel,
    /// The region key staged for the frame being brought up (`stage_region`),
    /// promoted to `region_show` by the lock-step commit — the region half of
    /// `PaneTex`'s `pending`/`front` pair, so a pane can never pair one frame's
    /// base with another frame's region.
    region_want: Option<roi::RegionKey>,
    /// This pane's screen rect as of the last time it was drawn (its grid cell,
    /// or the whole image area in Single / A-B). Captured at draw time because
    /// that is where the layout is authoritative, and read one frame later by
    /// the adaptive-render staging (`roi_plan` / region geometry), which runs
    /// before layout — the same one-frame-stale convention as `last_area` and
    /// `needs_fit`. Zero-sized until the pane has been drawn once, which simply
    /// keeps adaptive rendering off for that first frame.
    cell: Rect,
    /// The adaptive-render region `draw_pane` paints over this pane's base — the
    /// committed half of the pair, promoted from `region_want` by the lock-step
    /// commit, so it always belongs to the frame the base is showing. It keeps
    /// the *previous* origin while a newly wanted one renders, so a pan never
    /// blanks the sharp layer. `None` when adaptive rendering is off or inactive
    /// for this pane.
    region_show: Option<roi::RegionKey>,
    /// The regions of the frames rendered ahead of playback (`render_ahead`),
    /// rebuilt every update: protected from the cache's retirement and
    /// eviction until they are shown or no longer upcoming.
    region_ahead: Vec<roi::RegionKey>,
    /// The full-resolution patch the magnifying glass is drawing from on this
    /// pane (`canvas::lens`), protected like the shown region while it is.
    lens_key: Option<roi::RegionKey>,
}

/// A pane's auto-reload file-watch state: watch the source file(s) on disk and
/// reload when they change. Never enabled for a Compute pane (it has no file —
/// it uses its own Auto-refresh).
#[derive(Default)]
struct Watch {
    /// The "Auto-reload" toggle: whether this pane is watching its source at all.
    on: bool,
    /// Signature of the currently-loaded on-disk contents, the baseline changes
    /// are measured against. `None` until the first successful stat establishes
    /// it (so enabling the watch never triggers an immediate reload).
    loaded: Option<FileSig>,
    /// A changed-but-not-yet-settled signature and when it was first seen, for the
    /// `WATCH_DEBOUNCE` quiescence check; reset each time the signature changes
    /// again (i.e. while the file is still being written).
    seen: Option<(FileSig, f64)>,
    /// When this pane's source was last *requested* to be signed. Per pane, not
    /// global, because the interval scales with the source's file count
    /// (`CimApp::watch_interval`) — a lone TIFF keeps polling at `WATCH_POLL`
    /// while a long run alongside it backs off.
    polled_at: f64,
}

/// A pane's background bulk-load mode.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Eager {
    /// Not bulk-loading.
    #[default]
    Off,
    /// "Load all": decode every known frame and drive the frontier to the end.
    /// Downgraded to `Offsets` if the frame cache fills, so length discovery
    /// still finishes (headers alone) instead of stalling.
    Full,
    /// "Load offsets": drive the frontier to the end with **metadata-only**
    /// probes (discover the true length via headers), decoding no pixels — so
    /// the timeline reaches its end without filling the cache.
    Offsets,
}

pub struct CimApp {
    config: Config,
    /// The config as last written to disk. `config` is edited live and written
    /// back automatically once an edit settles (`autosave_config`); this is the
    /// on-disk copy, so a write is skipped when nothing actually differs.
    saved_config: Config,
    /// The config as of the previous frame, used only to notice *that* an edit
    /// happened (the widgets write straight into `config`, so there's no single
    /// place to hook). A change re-arms `autosave_at`.
    seen_config: Config,
    /// When the pending config write is due — `CONFIG_AUTOSAVE_DEBOUNCE` after
    /// the last edit. `None` when nothing is waiting to be written.
    autosave_at: Option<f64>,
    panes: Vec<Pane>,
    next_id: u64,

    // Shared view/timeline that every synced pane follows.
    shared_view: ViewTransform,
    shared_frame: usize,
    /// The tone settings every `sync_tone` pane follows.
    shared_visual: Visual,
    /// Shared display rotation in degrees — the **Geometry** sync group
    /// (`sync_geometry`), independent of the Visualization sync.
    shared_rotation: f32,
    /// Shared display flip — the Geometry sync group, like `shared_rotation`.
    shared_flip: [bool; 2],
    /// A requested timeline frame not yet reachable because the sequence's
    /// length is still being discovered (e.g. from `--frame` at launch). While
    /// set, discovery is driven forward until this frame exists, then the
    /// timeline jumps to it. Cleared by any manual frame navigation.
    pending_seek: Option<usize>,
    /// Edit buffer for the typeable frame-index field in the frame bar. Mirrors
    /// `shared_frame` unless the field currently has focus (the user is typing a
    /// target), so a jump can be committed on Enter without stepping through the
    /// intervening frames.
    frame_edit: String,
    /// Edit buffer for the toolbar's typeable zoom factor (`x2`, `x1/4`): the
    /// live zoom unless the field has focus.
    zoom_edit: String,
    /// Edit buffer for the Settings UI-scale field: the configured scale
    /// unless the field has focus (applied on Enter / focus loss only).
    ui_scale_edit: String,

    mode: Mode,
    current: usize, // focused pane (single view / keyboard target)
    /// A Single-view switch to another media that waits for that media's
    /// texture of the shown frame (`focus_media`). Its texture is otherwise from
    /// whenever it was last on screen — an older frame — and with an off-thread
    /// render (a C++ operator) that stale frame showed until the new one landed,
    /// reading as a jump back and forth. `refresh_textures` stages it beside
    /// `current` and makes it `current` with the lock-step commit.
    pending_current: Option<usize>,
    /// Pane whose sequence drives the shared timeline / playback / scrubber.
    /// Decoupled from `current` so selecting a still to view doesn't take over
    /// (or hide) the transport. Kept pointing at a sequence by `ensure_control`.
    control: usize,
    slot_a: usize, // A/B view operands
    slot_b: usize,
    ab_split: f32, // 0..1 divider position
    ab_handle_grabbed: bool,

    /// Playback transport (play/pause, loop window, fps, fast-forward). See
    /// [`Playback`].
    playback: Playback,

    show_settings: bool,
    show_manager: bool,
    /// The single global **Transformations** panel (toolbar button / `V`): its
    /// contents track the currently selected pane (`current`).
    show_transform: bool,
    /// The "View command" window: shows a `cim …` line that reopens the current
    /// files at the current view, for copying / sharing.
    show_viewcmd: bool,
    viewcmd: ViewCmdOpts,
    /// The Layers window (§19, `draw_layers_panel`), and how every
    /// pane's layers are shown.
    show_layers: bool,
    layer_view: crate::layers::Display,
    /// The layer selected in the Layers window (its pane's id, its file): the
    /// kinds whose look the Display section shows.
    layer_sel: Option<(u64, PathBuf)>,
    /// The Layers window's class list: its filter, and whether it is sorted by
    /// count (else by name).
    layer_class_filter: String,
    layer_class_by_count: bool,
    /// The ontology and mapping every pane's classes are read through (§19).
    layer_classes: crate::layers::ClassFiles,
    /// The plugins' layers' options that aren't at their default (§20.4), by
    /// plugin then key: shared by every layer of a plugin.
    layer_opts: BTreeMap<String, BTreeMap<String, f64>>,
    /// What the plugins' layers have drawn, by pane id and layer uid.
    plugin_shown: HashMap<(u64, u64), plugin_layers::Shown>,
    /// The Help window, rendering the external `help.md` (see [`help`]).
    show_help: bool,
    /// The panels moved into the view, each with its place among the
    /// view's items (`dock::slot_order`).
    docked: Vec<(PanelKind, usize)>,
    /// The panel in the view being dragged to another cell, and where in its
    /// cell it was grabbed (`dock::drive_panel_drag`).
    panel_drag: Option<(PanelKind, Vec2)>,
    /// The side panels dragged away from the panel they dock beside
    /// (`dock::side_area`): they float where the user left them.
    side_free: HashSet<PanelKind>,
    /// The windows docked on a side of the view, beside the panes, in order
    /// along their sides (`side_dock`).
    sided: Vec<(PanelKind, Side)>,
    /// Each side's thickness: left, right, top, bottom (`side_dock`).
    side_size: [f32; 4],
    /// Each docked window's share of its side's length (`side_dock::Weights`).
    side_weight: side_dock::Weights,
    /// The view's whole area last frame, and whether the docks' layout
    /// snaps this frame instead of easing (`side_dock::lay_out_sides`).
    dock_full: Rect,
    dock_snap: bool,
    /// A seam between docks is being dragged (`side_dock::side_seams`).
    seam_held: bool,
    /// Each window's title as last shown, for the docking label.
    panel_titles: HashMap<PanelKind, String>,
    /// A window held over the view, which Ctrl docks on a side.
    side_drag: Option<SideDrag>,
    /// A press on a docked window's background, which lifts it once the
    /// pointer moves (`side_dock::lift_side`): the window and the grab.
    side_press: Option<(PanelKind, Vec2)>,
    /// Windows out of a side, to put back where they floated before.
    refloat: HashSet<PanelKind>,
    /// The DAI window (toolbar **DAI**, shown while some media has DAI).
    dai_panel: dai_panel::DaiPanel,
    dai_filter: dai_filter::DaiFilter,
    /// The timeline by time (§20.7).
    times: times::Times,
    /// The loaded help document, in the UI's language (`help::load`): read on
    /// first open, again when the language changes, and by the window's Reload
    /// button — so editing `help.md` doesn't need a restart.
    help_doc: Option<help::HelpDoc>,
    rebinding: Option<Action>,
    /// The side panel open beside Settings: Profiles or Shortcuts, one at a
    /// time (both toggles in Settings).
    settings_side: Option<PanelKind>,
    /// The profiles' panel state (`profiles.rs`).
    profiles: profiles::ProfilesUi,
    /// A Compute pane's in-pane **Compute** / **Refresh** button was clicked.
    /// Deferred so the recompute runs at the *top* of the next update, before
    /// `refresh_textures`, so the fresh result re-renders and commits in the same
    /// lock-step group as the other panes. `recompute_pane` bumps `render_gen`
    /// (its frame data changed but its `(frame, sig)` identity didn't) rather than
    /// nulling `tex`, so the last frame keeps showing until the new one is ready —
    /// no black flash.
    pending_recompute: Option<u64>,

    /// The **Probe** panel: which probe it shows, on which tab (`probe`).
    probe: probe::Probe,
    /// The right-click menu open on a probe drawn on the images (`probes`).
    probe_menu: Option<probes::ProbeMenu>,
    /// The user's chats with the agent, and the Agent panel (`chat`, §19.4).
    chats: chat::Chats,
    /// The popups offering an action (`notice.rs`).
    notices: notice::Notices,
    /// Every zone, line and pinned pixel drawn, numbered (`probes`).
    probes: probes::ProbeList,
    /// The Over time tab's per-frame measurements (`measure`).
    measure: measure::Measure,
    /// The plugins' measurements (`plugin_measures`).
    measures: plugin_measures::Measures,
    /// The Pipette tool's probe (`pipette`).
    pipette: pipette::Pipette,
    /// Its histogram's y scale (`Lin | Log`), view-only.
    zone_log: bool,
    /// Its x-axis zoom, back to the whole axis when it closes or a new zone is
    /// drawn.
    zone_zoom: plot_zoom::PlotZoom,
    /// The zone histograms last drawn whole, and the axis they are binned
    /// on: drawn while the next frame's are computed (playing), so the plot
    /// never blanks between two frames.
    zone_plot_held: Option<HeldZonePlot>,
    /// Right-drag statistics region, in IMAGE space (like `export_region`), so
    /// the same crop and its per-pane stats replicate across every pane. `None`
    /// = no region selected.
    stats_region: Option<Rect>,
    /// Bumped whenever `stats_region` changes, so cached per-pane stats and
    /// region-tone textures know to recompute.
    stats_gen: u64,
    /// In-progress stats-region right-drag. See [`RegionSel`].
    region_sel: RegionSel,
    /// In-progress move / resize of `stats_region` (see [`RegionEdit`]).
    stats_edit: RegionEdit,

    // ---- intensity-profile line (shift + right-drag) --------------------
    /// The editable profile line in IMAGE space, replicated across every pane;
    /// `None` until one is drawn.
    line_profile: Option<LineProfile>,
    /// In-progress profile-line shift+right-drag. See [`LineSel`].
    line_sel: LineSel,
    /// What a left-drag on an image does, picked on the rail.
    tool: rail::Tool,
    /// Where the left-drag that started this pass on the pane being drawn was
    /// pressed, when the tool draws with it (`tool_drag_start`).
    tool_start: Option<Pos2>,
    rail: rail::Rail,
    /// Position along the profile line (in line pixels, `0..length`) currently
    /// hovered in the Line-profile plot, echoed back as a green marker on the
    /// line in every pane. `None` whenever the pointer is off the plot.
    line_hover: Option<f32>,
    /// Its plot's x-axis zoom, back to the whole line with a new line.
    line_zoom: plot_zoom::PlotZoom,

    /// Edit buffer for the Transformations popup's typeable rotation angle, and
    /// the pane id currently being edited (so the buffer isn't overwritten with
    /// the live value mid-typing). Mirrors the frame-bar `frame_edit` pattern.
    rotation_edit: String,

    /// The operator-parameters panel docked beside the Transformations panel
    /// (the ⚙ next to an operator tone) and its edit state.
    op_panel: canvas::OpPanel,
    /// The LUT editor docked beside the Transformations panel and the state its
    /// plots share with the panel's histogram (selected point, last readout).
    lut: canvas::LutState,
    /// The user's own operator presets (`op_presets.json` beside the config).
    op_presets: crate::op_params::UserPresets,

    /// Export-panel state (settings, region selection, running job). See [`Export`].
    export: Export,
    /// Transient notification shown top-right in the toolbar (e.g. "Settings
    /// saved"). Any `status.set(…)` auto-expires after `STATUS_TTL` — `tick`
    /// detects a fresh message and stamps its time, so every current/future
    /// call gets the timeout for free.
    status: StatusLine,
    /// When the oldest DAI lookup still in flight started (`ctx` time), for
    /// the toolbar's "Loading DAI…" note; `None` while none is.
    dai_wait_since: Option<f64>,
    /// Global error not tied to a sequence — rendered as a modal popup.
    error_popup: Option<String>,
    /// The startup open (from the command line) is still pending; cleared when
    /// it lands (`poll_opening`).
    startup_open: bool,
    /// Close the app when `error_popup` is dismissed: the command line named
    /// media but none of them opened.
    quit_on_dismiss: bool,
    /// Whether the UI bars (toolbar, frame bar, pane headers/footers) are shown.
    /// All of them float **over** the image area (nothing reserves layout space),
    /// so toggling this — `Action::ToggleChrome` — shows an image-only view
    /// without moving the images. Transient (always back on at startup); every
    /// keyboard shortcut still works while hidden.
    show_chrome: bool,
    /// Set while hiding the UI (`Action::ToggleChrome`) has the image-only
    /// overlay up: the image area's rect **in screen coordinates** just before,
    /// which the panes keep laying out in — in whichever window draws them — so
    /// the images don't move.
    chrome_fullscreen: Option<Rect>,
    /// The image-only fullscreen window over this one while the UI is hidden
    /// (`overlay::Overlay`), with this window's client rect when it opened and
    /// its monitor's (screen points), which it opens on.
    overlay: overlay::Overlay,
    overlay_at: Rect,
    overlay_rect: Rect,
    /// The overlay's native window while it is cloaked (Windows; `overlay`),
    /// and this window's (its X11 id on Linux, none on Wayland).
    overlay_hwnd: Option<isize>,
    root_hwnd: Option<isize>,
    /// This pass's `(layout area, window area)` while `chrome_fullscreen` pins
    /// the layout: panes paint out to the window's edges (`CimApp::bleed`).
    bleed: Option<(Rect, Rect)>,
    /// Measured heights of the two full-width global bars (toolbar, frame bar),
    /// captured when they're drawn each frame. A top-row pane header (and a
    /// bottom-row footer) is pushed clear of the bar covering that window edge so
    /// the two stack **adjacently** instead of the global bar painting over the
    /// pane bar. Zero when a bar isn't shown. See `chrome_insets`.
    toolbar_h: f32,
    framebar_h: f32,
    /// Display scale (`ctx.pixels_per_point`), captured each frame. Grid cell
    /// edges are snapped to this pixel grid so vertically/horizontally adjacent
    /// cells share an *exact* boundary — a fractional edge otherwise anti-aliases
    /// into a faint seam that reads as a gap beneath a pane's footer.
    ppp: f32,
    /// The panes' area: the view's, less the windows docked on its sides.
    last_area: Rect,
    /// The view's whole area, under the bars and the docks.
    full_area: Rect,
    /// The hovered pane's cursor position in **image space**, recomputed each
    /// frame in `draw_central`. Replicated across every pane (a red dot + the
    /// per-pane pixel value) so the same source pixel can be read everywhere.
    cursor_img: Option<Vec2>,
    /// The pane the cursor is over (the source of `cursor_img`). The red dot is
    /// **not** drawn on it — its own OS cursor already marks the spot.
    cursor_pane: Option<usize>,
    /// The magnifying glass: `Some(factor)` while it is on (`Action::ToggleLens`),
    /// the magnification over each pane's own zoom; the wheel changes it, and
    /// every use starts again at `canvas::LENS_DEFAULT`.
    lens: Option<f32>,
    /// Where the lens is centred this frame: the hovered pane, the screen area
    /// mapping it, and the image point under the cursor — unlike `cursor_img`,
    /// also off the image's pixels, so the lens follows the cursor anywhere
    /// over a pane. `None` while the cursor is over no pane, or over a bar.
    lens_at: Option<(usize, Rect, Vec2)>,
    drag_src: Option<usize>,
    /// Where the pointer held the dragged pane: its offset from the cell's
    /// top-left, kept while the pane follows the pointer.
    drag_grab: Vec2,
    /// Until this time (`InputState::time`) the grid's panes glide into place
    /// after a drop; otherwise they snap, so a resize never lags.
    drag_settle: f64,
    /// Alt-drag rotation in progress: (pane idx, screen pivot = image centre,
    /// pointer angle at grab, pane rotation° at grab). Photoshop-style — the pane
    /// spins to follow the cursor around its centre.
    rotate_drag: Option<(usize, Pos2, f32, f32)>,
    /// When a drag last panned a pane (`ctx` time, s): an operator pane's
    /// regions wait for the view to settle (`PAN_SETTLE`).
    panned_at: f64,
    /// When the last update started (debug timing: `Metrics::interval`).
    update_at: Option<std::time::Instant>,
    /// Row being dragged to reorder in the ☰ Media manager (a pane vec index).
    manager_drag: Option<usize>,
    /// The pointer's height below the dragged row's top.
    manager_grab: f32,
    /// Until this time the Media manager's rows glide into place after a drop.
    manager_settle: f64,
    /// The Media manager list's height, once dragged by its bottom edge
    /// (`None`: as tall as `MANAGER_ROWS` rows, scrolling past them).
    manager_list_h: Option<f32>,
    /// A pane title being renamed in place (double-click on the header title):
    /// the pane's id and the text being edited. Committed on Enter or when the
    /// field loses focus, dropped on Escape.
    renaming: Option<(u64, String)>,
    /// Pane-lifecycle actions queued during the draw (buttons can't mutate
    /// `panes` mid-draw); drained in order by `apply_deferred` after drawing.
    deferred: Vec<Deferred>,
    /// Panes loaded/described but not yet added, held while the ">8 sequences"
    /// resource warning is up. Confirmed → `commit_open`; declined → quit.
    pending_open: Option<Vec<OpenItem>>,
    /// View state deferred alongside `pending_open` (the startup CLI path), so
    /// `--frame`/`--mode`/… still apply once the user confirms the open.
    pending_view: Option<cli::ViewState>,
    /// Opens still loading in the background, oldest first.
    opening: VecDeque<lifecycle::Preload>,

    work: workers::Workers,
    /// The `jp2_max_mp` the open JPEG 2000 panes were decoded at, so a change
    /// re-levels them once (see `relevel_jp2_panes`).
    jp2_max_mp_active: usize,
    /// The `cpu_budget` the live `decoder` pool and rayon pool were built for.
    /// When the Settings budget changes, both are rebuilt to match (`update`).
    cpu_budget_active: usize,
    /// The `cpp_lib_dir` value the operator libraries were last (auto-)loaded
    /// from. When the setting changes, `update` retries loading from the new
    /// folder (`load_cpp_libs`) so a corrected path applies without a restart.
    cpp_dir_active: String,
    preview: Preview,
    /// Pipeline timing profiler and its window toggle — only populated / shown
    /// when launched with `CIM_DEBUG=1` (see `crate::debug`).
    metrics: crate::debug::Metrics,
    show_debug: bool,
    /// Exponential moving average of a real frame decode's wall time, in seconds.
    /// Always maintained (unlike `metrics`, which is `CIM_DEBUG`-only) so playback
    /// prefetch depth can adapt to how slow decoding actually is (`prefetch_depth`).
    decode_ema_secs: f32,
    /// The same for one render job on each pane's worker (tone map, operators,
    /// expansion), by pane id: `render_ahead` queues as deep as the slowest
    /// pane needs, and renders every step only while all of them together
    /// leave room (`ahead_stride`).
    render_ema: HashMap<u64, f32>,
    /// Playback steps committed, and how many of them had to wait for a render
    /// or decode after they were due — the debug window's measure of whether
    /// rendering ahead keeps up.
    steps_committed: u64,
    steps_waited: u64,
    /// Texture bytes handed to egui so far this update, and in the last one —
    /// what the paint after it copies to the display side (always counted,
    /// for the upload budget; the debug window shows it).
    uploaded_now: usize,
    uploaded_last: usize,
    /// The bytes of textures one playback commit shows, all panes together —
    /// what the upload budget has to let through every update.
    step_bytes: usize,
    /// The least texture data uploaded per update before frames rendered
    /// ahead wait for a later one ([`UPLOAD_FLOOR`]; a field so a test can
    /// lower it).
    upload_floor: usize,
    /// True while a "Load all" / "Load offsets" batch is still running, so the
    /// status line can be cleared once every queued frame/probe has landed.
    decoding_all: bool,
    /// Set when a running "Load all" hit the frame-cache budget and had to fall
    /// back to offsets-only (headers) for the remaining frames — so not the whole
    /// sequence is resident in memory.
    load_cache_exhausted: bool,
    /// A "Load all" was started from the **export** panel: on completion, if the
    /// cache was too small (`load_cache_exhausted`), warn with a modal.
    export_load_pending: bool,
    /// A non-error modal notice (e.g. the export cache-too-small warning).
    warn_popup: Option<String>,
    /// Monotonic per-frame counter driving cache LRU recency.
    clock: u64,
    /// The GPU display path, or `None` in CPU mode / on a machine with no usable
    /// adapter. Cleared for the rest of the session the first time the GPU
    /// refuses a frame, which sends every later render back to the CPU — see
    /// [`GpuState`] and `crate::gpu`.
    gpu: Option<GpuState>,
    /// The `hardware_accel` setting this run actually started with. The renderer
    /// can only be chosen before the window exists, so Settings compares against
    /// this to say when a change needs a restart.
    gpu_accel_active: bool,
    /// Cached answer to "is there a hardware adapter on this machine?". Probed
    /// lazily by `gpu_status`, because opening a device costs enough not to do it
    /// on every repaint of the Settings window.
    gpu_probe: Option<Option<String>>,
    /// Windows: the main window's Win32 handle while it is still DWM-cloaked
    /// against the startup white flash; `tick` uncloaks and clears it once the
    /// first maximized frame has been presented (see `platform::set_cloak`).
    #[cfg(windows)]
    cloaked_hwnd: Option<isize>,
    /// A windowless export run (`headless`): no config autosave, and the
    /// many-sequences confirmation answers itself.
    headless: bool,
    /// The agent's control channel while this cim holds the user's endpoint
    /// (§19.4); opened by [`Self::new`], so never on a headless run.
    channel: Option<crate::channel::Server>,
    /// The agent's requests still waiting (`app/agent.rs`).
    agent: agent::Agent,
}

impl CimApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        preload: lifecycle::Preload,
        view: cli::ViewState,
    ) -> Self {
        // eframe shows the window right after the first frame is *painted* but
        // just before it is *presented* (`set_visible` runs before
        // `swap_buffers` in its glow backend), so on Windows the DWM can
        // composite the still-blank window first — an intermittent white flash
        // at startup. Cloak the window now: a cloaked window is fully managed
        // (shown, resized, maximized) but never composited to the screen, so
        // no show/present race can flash anything. `tick` uncloaks it once the
        // first maximized frame has actually been swapped.
        let root = platform::root_window(cc);
        #[cfg(windows)]
        if let Some(hwnd) = root {
            platform::set_cloak(hwnd, true);
        }
        let mut app = Self::with_context(&cc.egui_ctx, config, preload, view);
        // Present exactly when `main` resolved this run to GPU mode and
        // eframe actually gave us the wgpu renderer.
        app.gpu = GpuState::new(cc);
        // Its Win32 handle or X11 window id (none on Wayland), for
        // `native_window` and the overlay. No handle on Windows (unexpected)
        // means no cloak: worst case a white flash, never a stuck-invisible
        // window.
        app.root_hwnd = root;
        #[cfg(windows)]
        {
            app.cloaked_hwnd = root;
        }
        // The agent's channel: this cim listens unless another of the user's
        // holds it — a cim launched by hand never changes the one there.
        match crate::channel::listen(Some(cc.egui_ctx.clone())) {
            crate::channel::Opened::Listening(server) => app.channel = Some(server),
            crate::channel::Opened::Taken => app.status.set(t!(
                "status.channel_taken",
                at = crate::channel::Endpoint::for_user().display()
            )),
            crate::channel::Opened::Failed(err) => {
                app.status.set(t!("status.channel_failed", err = err))
            }
        }
        app
    }

    /// Build the app on `ctx` alone — no window, no GPU. [`Self::new`] adds
    /// what the window brings; the windowless export (`headless`) uses this
    /// directly, so both run the very same state and code.
    pub(super) fn with_context(
        ctx: &egui::Context,
        config: Config,
        preload: lifecycle::Preload,
        view: cli::ViewState,
    ) -> Self {
        let min_score = config.layer_min_score;
        let mut style = (*ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        // The chrome bars (toolbar / frame bar) fill with `panel_fill`, and every
        // selectable button/tab (mode tabs, Media/Transformations/Export/… toggles)
        // highlights with `selection.bg_fill` — point both at the shared consts so
        // all bars share one gray and every "activated" widget shares one blue.
        style.visuals.panel_fill = BAR_FILL;
        style.visuals.selection.bg_fill = ACCENT;
        // Point every text state at the shared tones (the foreground counterpart
        // to the fills above): plain labels use `noninteractive`, a button at rest
        // uses `inactive`, hover/press use `hovered`/`active`, and a selected tab
        // (selectable_label) takes `selection.stroke`. One place to retint text.
        style.visuals.widgets.noninteractive.fg_stroke.color = TEXT_DEFAULT;
        style.visuals.widgets.inactive.fg_stroke.color = TEXT_BUTTON;
        style.visuals.widgets.hovered.fg_stroke.color = TEXT_BUTTON_HOVER;
        style.visuals.widgets.active.fg_stroke.color = TEXT_BUTTON_HOVER;
        style.visuals.selection.stroke.color = TEXT_BUTTON_ACTIVE;
        // The on-hover button fill, shared with the hand-painted header buttons.
        style.visuals.widgets.hovered.weak_bg_fill = BUTTON_HOVER_FILL;
        style.visuals.widgets.hovered.bg_fill = BUTTON_HOVER_FILL;
        // Square corners everywhere: windows, menus, and every widget state.
        let sq = egui::CornerRadius::ZERO;
        style.visuals.window_corner_radius = sq;
        style.visuals.menu_corner_radius = sq;
        for w in [
            &mut style.visuals.widgets.noninteractive,
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            w.corner_radius = sq;
        }
        // No drop shadows under windows / popups (e.g. the Compute pane form).
        style.visuals.window_shadow = egui::epaint::Shadow::NONE;
        style.visuals.popup_shadow = egui::epaint::Shadow::NONE;
        // Interface text (Step, the frame readout, the rate…) isn't text to
        // copy: a drag over it would only select it. What is worth copying —
        // file names, errors, the help, the debug figures — opts back in.
        style.interaction.selectable_labels = false;
        ctx.set_global_style(style);

        ctx.set_fonts(app_fonts());

        // `main` already applied the CPU and JPEG 2000 budgets, before the
        // startup files began loading.
        let cpu_budget = config.cpu_budget;
        let (threads, _) = crate::cpu::split(cpu_budget);
        let jp2_max_mp = config.jp2_max_mp;
        // Load the optional proprietary operator libraries from the configured
        // folder (or, when unset, by their hard-coded names via LD_LIBRARY_PATH).
        // Each operator is independent; a missing library just leaves its feature
        // disabled and never blocks startup.
        let cpp_dir = cpp_lib_dir(&config);
        crate::imageproc::init(cpp_dir.as_deref());
        crate::imageproc::set_force_non_u16(config.force_ops_non_u16);
        crate::imageproc::set_gpu_operators(config.gpu_operators);
        let cpp_dir_active = config.cpp_lib_dir.clone();
        let accel_active = config.hardware_accel;
        let step = config.step.max(1);

        let mut app = Self {
            saved_config: config.clone(),
            seen_config: config.clone(),
            autosave_at: None,
            config,
            panes: Vec::new(),
            next_id: 0,
            shared_view: ViewTransform::default(),
            shared_frame: 0,
            shared_visual: Visual::default(),
            shared_rotation: 0.0,
            shared_flip: [false; 2],
            pending_seek: None,
            frame_edit: String::new(),
            zoom_edit: String::new(),
            ui_scale_edit: String::new(),
            mode: Mode::Grid,
            current: 0,
            pending_current: None,
            control: 0,
            slot_a: 0,
            slot_b: 0,
            ab_split: 0.5,
            ab_handle_grabbed: false,
            playback: Playback {
                fast_forward: step,
                ..Default::default()
            },
            show_settings: false,
            show_manager: false,
            show_transform: false,
            show_viewcmd: false,
            viewcmd: ViewCmdOpts::default(),
            show_layers: false,
            layer_view: crate::layers::Display {
                min_score,
                ..Default::default()
            },
            layer_sel: None,
            layer_class_filter: String::new(),
            layer_class_by_count: true,
            layer_classes: Default::default(),
            layer_opts: BTreeMap::new(),
            plugin_shown: HashMap::new(),
            show_help: false,
            docked: Vec::new(),
            panel_drag: None,
            side_free: HashSet::new(),
            sided: Vec::new(),
            side_size: side_dock::DEFAULT_SIDE_SIZE,
            side_weight: Default::default(),
            dock_full: Rect::NOTHING,
            dock_snap: true,
            seam_held: false,
            panel_titles: HashMap::new(),
            side_drag: None,
            side_press: None,
            refloat: HashSet::new(),
            dai_panel: Default::default(),
            dai_filter: Default::default(),
            times: times::Times::new(ctx.clone()),
            help_doc: None,
            rebinding: None,
            settings_side: None,
            profiles: Default::default(),
            pending_recompute: None,
            probe: Default::default(),
            probe_menu: None,
            chats: Default::default(),
            notices: Default::default(),
            probes: Default::default(),
            zone_log: false,
            zone_zoom: Default::default(),
            zone_plot_held: None,
            stats_region: None,
            stats_edit: RegionEdit::default(),
            stats_gen: 0,
            region_sel: RegionSel::default(),

            line_profile: None,
            line_sel: LineSel::default(),
            tool: Default::default(),
            tool_start: None,
            rail: Default::default(),
            line_hover: None,
            line_zoom: Default::default(),
            rotation_edit: String::new(),
            op_panel: Default::default(),
            lut: Default::default(),
            op_presets: crate::op_params::UserPresets::load(),

            export: Export::default(),
            status: StatusLine::default(),
            dai_wait_since: None,
            error_popup: None,
            startup_open: false,
            quit_on_dismiss: false,
            show_chrome: true,
            chrome_fullscreen: None,
            overlay: overlay::Overlay::Off,
            overlay_at: Rect::NOTHING,
            overlay_rect: Rect::NOTHING,
            overlay_hwnd: None,
            root_hwnd: None,
            bleed: None,
            toolbar_h: 0.0,
            framebar_h: 0.0,
            ppp: 1.0,
            last_area: Rect::NOTHING,
            full_area: Rect::NOTHING,
            cursor_img: None,
            cursor_pane: None,
            lens: None,
            lens_at: None,
            drag_src: None,
            drag_grab: Vec2::ZERO,
            drag_settle: 0.0,
            rotate_drag: None,
            panned_at: f64::NEG_INFINITY,
            update_at: None,
            manager_drag: None,
            manager_grab: 0.0,
            manager_settle: 0.0,
            manager_list_h: None,
            renaming: None,
            deferred: Vec::new(),
            pending_open: None,
            pending_view: None,
            opening: VecDeque::new(),
            work: workers::Workers::new(threads, ctx),
            measure: measure::Measure::new(),
            measures: Default::default(),
            pipette: Default::default(),
            cpu_budget_active: cpu_budget,
            jp2_max_mp_active: jp2_max_mp,
            cpp_dir_active,
            preview: Preview::default(),
            metrics: crate::debug::Metrics::default(),
            decode_ema_secs: 0.0,
            render_ema: HashMap::new(),
            steps_committed: 0,
            steps_waited: 0,
            uploaded_now: 0,
            uploaded_last: 0,
            step_bytes: 0,
            upload_floor: UPLOAD_FLOOR,
            show_debug: false,
            decoding_all: false,
            load_cache_exhausted: false,
            export_load_pending: false,
            warn_popup: None,
            clock: 0,
            gpu: None,
            gpu_accel_active: accel_active,
            gpu_probe: None,
            #[cfg(windows)]
            cloaked_hwnd: None,
            headless: false,
            channel: None,
            agent: Default::default(),
        };
        app.restore_docks();
        // The view applies once the panes exist (`commit_open`).
        app.pending_view = Some(view);
        app.startup_open = preload.inputs > 0;
        preload.set_waker(ctx);
        app.opening.push_back(preload);
        if let Some(err) = crate::proprietary::load_error() {
            app.status.set(t!("status.proprietary_failed", err = err));
        }
        app
    }
    /// What the acceleration toggle means on *this* machine, for the readout
    /// beside the Settings checkbox — the toggle says nothing on its own, since
    /// enabling it depends entirely on whether there is a card to find. Reports
    /// the running state first, and only probes for an adapter when there isn't
    /// one to report; the probe opens a throwaway device, so its answer is
    /// remembered.
    pub(super) fn gpu_status(&mut self) -> String {
        if let Some(g) = &self.gpu {
            return t!("settings.backend_using", gpu = g.describe()).into_owned();
        }
        if !self.config.hardware_accel {
            return t!("settings.backend_cpu_only").into_owned();
        }
        let probe = self
            .gpu_probe
            .get_or_insert_with(crate::gpu::adapter_summary);
        match probe {
            Some(name) => t!("settings.backend_found", gpu = name).into_owned(),
            None => t!("settings.backend_none").into_owned(),
        }
    }

    /// The decode pool's share of the configured CPU budget (`crate::cpu`).
    /// Read each update so a Settings change rebuilds the pool.
    pub(super) fn resolve_decode_threads(&self) -> usize {
        crate::cpu::split(self.config.cpu_budget).0
    }
    // ---- per-pane state resolution --------------------------------------

    pub(super) fn view_ref(&self, i: usize) -> &ViewTransform {
        if self.panes[i].sync_spatial {
            &self.shared_view
        } else {
            &self.panes[i].transform
        }
    }

    pub(super) fn view_mut(&mut self, i: usize) -> &mut ViewTransform {
        if self.panes[i].sync_spatial {
            &mut self.shared_view
        } else {
            &mut self.panes[i].transform
        }
    }

    /// Frame actually shown. Synced media follow the shared timeline but a
    /// shorter sequence *holds on its last frame* once the timeline runs past
    /// its end (rather than wrapping early), then loops with the selected media.
    /// Un-synced media wrap within their own length.
    pub(super) fn frame_disp(&self, i: usize) -> usize {
        crate::tone::synced_index(
            self.shared_frame,
            self.panes[i].media.frame_count(),
            self.panes[i].sync_temporal,
            self.panes[i].frame,
            self.time_map(i).map(|m| &**m),
        )
    }

    /// Pane `i`'s frame as shown ([`frame_disp`](Self::frame_disp)), once decoded;
    /// none while it shows nothing ([`blank`](Self::blank)).
    pub(super) fn shown_frame(&self, i: usize) -> Option<std::sync::Arc<media::FrameData>> {
        if self.blank(i) {
            return None;
        }
        self.panes[i].media.resident(self.frame_disp(i))
    }

    /// The frame a synced pane `i` is to show at position `t` of the shared
    /// timeline, discovered or not: [`frame_disp`](Self::frame_disp) before it
    /// holds on the last known one. A position is not a frame of every media, so
    /// whatever turns one into the other asks here.
    pub(super) fn timeline_frame(&self, i: usize, t: usize) -> usize {
        self.time_map(i).map_or(t, |m| m.frame(t))
    }

    /// The frame pane `i` is to show now, discovered or not.
    pub(super) fn wanted_frame(&self, i: usize) -> usize {
        match self.panes[i].sync_temporal {
            true => self.timeline_frame(i, self.shared_frame),
            false => self.panes[i].frame,
        }
    }

    /// A pane whose target frame lies **beyond everything it has discovered** — a
    /// sequence loaded (or synced) behind an already-advanced timeline, so its
    /// target sits many pages past its frontier. Such a pane must discover
    /// forward before it can show the target; until then it **holds its last
    /// committed frame** and discovers with a metadata-only probe, rather than
    /// full-decoding and flipping through every page in between.
    ///
    /// Deliberately narrow so it never touches normal use: only for a
    /// still-discovering sequence, and only when the target is at or past the
    /// frontier. The shared frame is clamped to the control length (`update`), so
    /// the control pane is never "catching up" — this is for the *other*,
    /// shorter/newer synced panes.
    ///
    /// It applies **while playing** too, for the pane a `playback_limit` hold is
    /// waiting on: playback normally discovers frame-by-frame at the frontier, but
    /// a pane opened behind an already-advanced timeline would then decode every
    /// page it has to cross before playback could resume. Probing crosses them by
    /// header instead, so the hold lasts as briefly as possible.
    pub(super) fn catching_up(&self, i: usize) -> bool {
        // A decode/probe error stops discovery (the pane shows its error) — don't
        // keep re-probing (which would also busy-spin the immediate repaint).
        if self.panes[i].media.at_end() || self.panes[i].error.is_some() {
            return false;
        }
        self.wanted_frame(i) >= self.panes[i].media.frame_count()
    }

    // ---- effective Transformations (own, or shared when `sync_tone`) ------

    pub(super) fn visual(&self, i: usize) -> &Visual {
        if self.panes[i].sync_tone {
            &self.shared_visual
        } else {
            &self.panes[i].visual
        }
    }

    /// Drop pane `id`'s worker state and GPU display table (see
    /// [`workers::Workers::forget_pane`]).
    /// Every pane's render time set to `secs` (the tests' stand-in for
    /// measured renders).
    #[cfg(test)]
    pub(super) fn set_render_ema(&mut self, secs: f32) {
        self.render_ema = self.panes.iter().map(|p| (p.id, secs)).collect();
    }

    pub(super) fn forget_pane_work(&mut self, id: u64) {
        self.work.forget_pane(id);
        self.render_ema.remove(&id);
        self.measure.forget_pane(&mut self.work, id);
        if let Some(g) = &mut self.gpu {
            g.forget_pane(id);
        }
    }

    /// Drop the tinted overlay textures drawn from pane `src` (whose frames
    /// changed or which is gone).
    pub(super) fn drop_overlays_from(&mut self, src: u64) {
        let shared_src = self.shared_visual.overlay.map(|o| o.src_id);
        for p in &mut self.panes {
            let from = if p.sync_tone {
                shared_src
            } else {
                p.visual.overlay.map(|o| o.src_id)
            };
            if from == Some(src) {
                p.overlay_tex = None;
            }
        }
    }

    pub(super) fn visual_mut(&mut self, i: usize) -> &mut Visual {
        if self.panes[i].sync_tone {
            &mut self.shared_visual
        } else {
            &mut self.panes[i].visual
        }
    }

    /// Effective display rotation (degrees) — the shared angle when
    /// geometry-synced, else the pane's own.
    pub(super) fn rotation_of(&self, i: usize) -> f32 {
        if self.panes[i].sync_geometry {
            self.shared_rotation
        } else {
            self.panes[i].rotation
        }
    }

    /// Effective display flip `[horizontal, vertical]` — the shared one when
    /// geometry-synced, else the pane's own.
    pub(super) fn flip_of(&self, i: usize) -> [bool; 2] {
        if self.panes[i].sync_geometry {
            self.shared_flip
        } else {
            self.panes[i].flip
        }
    }

    /// Set pane `i`'s effective flip (the shared one when geometry-synced).
    pub(super) fn set_flip(&mut self, i: usize, flip: [bool; 2]) {
        if self.panes[i].sync_geometry {
            self.shared_flip = flip;
        } else {
            self.panes[i].flip = flip;
        }
    }

    /// Set pane `i`'s effective rotation (degrees): writes the shared angle when
    /// geometry-synced (so every synced pane turns together), else the pane's own.
    pub(super) fn set_rotation(&mut self, i: usize, deg: f32) {
        if self.panes[i].sync_geometry {
            self.shared_rotation = deg;
        } else {
            self.panes[i].rotation = deg;
        }
    }

    /// Whether pane `i`'s currently shown frame is an input the proprietary
    /// operators accept (`imageproc::accepts`). Used (with
    /// `ContrastMode::library_loaded` / `imageproc::details_available`) to gate
    /// the operator tones and the Details toggle in the popup. A not-yet-resident
    /// frame reads as unsupported until it loads.
    pub(super) fn pane_is_op_input(&self, i: usize) -> bool {
        let f = self.frame_disp(i);
        self.panes[i]
            .media
            .resident(f)
            .map(|fr| crate::imageproc::accepts(&fr))
            .unwrap_or(false)
    }

    /// Whether pane `i`'s current frame will actually run a proprietary operator
    /// (its resident frame is op-input and the wanted operator's library is
    /// loaded) — the pane-indexed form of [`crate::imageproc::ops_active`], used
    /// to gate both the off-thread render and the no-decimation rule.
    pub(super) fn pane_ops_active(&self, i: usize) -> bool {
        let f = self.frame_disp(i);
        let ops = self.ops_of(i);
        self.panes[i]
            .media
            .resident(f)
            .is_some_and(|fr| crate::imageproc::ops_active(&fr, ops))
    }

    /// Which proprietary operators pane `i`'s tone asks for — what every render
    /// of that pane passes down (`stage`, `render_region`, the render pool).
    /// Whether they actually *run* additionally depends on the frame and the
    /// loaded libraries: `imageproc::ops_active`.
    pub(super) fn ops_of(&self, i: usize) -> crate::imageproc::Ops {
        let v = self.visual(i);
        crate::imageproc::Ops::for_tone(v.contrast, v.details, v.tone.op_params)
    }

    /// Load any not-yet-loaded proprietary operator library from the configured
    /// folder, without a restart; when that makes one newly available, re-render
    /// every pane so it takes effect and note it in the toolbar. Safe at runtime:
    /// `imageproc::load_missing` never *unloads* a library, so it can't dangle the
    /// function pointers held by live render/export instances — panes that had the
    /// operator disabled simply built no instances, and re-rendering now creates
    /// fresh ones from the new library. A no-op when nothing new loads, so it's
    /// cheap to call on every folder change. (Repointing an already-loaded operator
    /// at a different folder still needs a restart.)
    pub(super) fn load_cpp_libs(&mut self) {
        let before = crate::imageproc::loaded();
        let dir = cpp_lib_dir(&self.config);
        let after = crate::imageproc::load_missing(dir.as_deref());
        if after == before {
            return; // nothing new loaded — don't thrash re-renders
        }
        self.drop_all_renders();
        // Name only what this call added (`load_missing` never unloads).
        let added = after.added_since(before);
        self.status
            .set(t!("status.libs_loaded", libs = added.names()).into_owned());
    }

    /// Drop every pane's rendered texture and the cached viewport regions, so
    /// they all re-render. For a change in *which panes run an operator* — a
    /// newly loaded library, or the force-non-uint16 setting — which the tone
    /// signature keying those caches doesn't see.
    fn drop_all_renders(&mut self) {
        for p in &mut self.panes {
            p.tex.clear();
            p.overlay_tex = None;
            p.region_show = None;
        }
        self.work.regions.clear();
        // Renders queued or in flight were made under the old rule but carry
        // the same identity (the change isn't in `tone_sig`), so they would
        // land and be shown: forget them, so their results are dropped.
        self.work.drop_renders();
    }

    /// Set a pane's **Visualization** sync flag. Turning it **off** snapshots the
    /// shared tone + overlay into the pane so nothing jumps; either way the pane
    /// re-renders. (Rotation rides `sync_geometry`, handled by `set_sync_geometry`.)
    pub(super) fn set_sync_tone(&mut self, i: usize, on: bool) {
        if self.panes[i].sync_tone == on {
            return;
        }
        if !on {
            self.panes[i].visual = self.shared_visual;
        }
        self.panes[i].sync_tone = on;
        self.panes[i].overlay_tex = None;
    }

    /// Set a pane's **Geometry** sync flag. Turning it **off** snapshots the
    /// shared rotation and flip into the pane so nothing jumps. Rotation is applied at
    /// draw time, so no texture to invalidate.
    pub(super) fn set_sync_geometry(&mut self, i: usize, on: bool) {
        if self.panes[i].sync_geometry == on {
            return;
        }
        if !on {
            self.panes[i].rotation = self.shared_rotation;
            self.panes[i].flip = self.shared_flip;
        }
        self.panes[i].sync_geometry = on;
        if on {
            // A Surface joining the sync takes the shared 3D view.
            self.adopt_surface_camera(i);
        }
    }

    /// The pane that drives the shared timeline / loop: the **Control** pane
    /// when it's a sequence, else the first sequence (a *still* Control still
    /// supplies the shared clip bounds, but only a sequence can drive the loop).
    /// Falls back to the clamped Control index when nothing is a sequence.
    /// On a timeline by time (§20.7), its reference.
    pub(super) fn loop_control(&self) -> usize {
        if self.panes.is_empty() {
            return 0;
        }
        let timed = self.times.driver().and_then(|id| self.pane_idx(id));
        if let Some(i) = timed.filter(|&i| self.panes[i].sync_temporal) {
            return i;
        }
        let c = self.control.min(self.panes.len() - 1);
        if self.panes[c].media.frame_count() > 1 {
            return c;
        }
        self.panes
            .iter()
            .position(|p| p.media.frame_count() > 1)
            .unwrap_or(c)
    }

    /// The pane whose playhead the **transport** drives — the scrubber, the
    /// frame counter, the next/previous-frame controls and playback.
    ///
    /// The **focused** pane when it is a temporally *unsynced* sequence: such a
    /// pane has its own playhead (`Pane.frame`) that `shared_frame` never moves,
    /// so unless the transport drives *that* one its frame controls would do
    /// nothing at all while the timeline appeared to run (§8). Otherwise the
    /// shared timeline's driver, `loop_control()` — which is also what an
    /// unsynced *Control* pane resolves to, so the timeline still describes the
    /// playhead it moves.
    pub(super) fn transport(&self) -> usize {
        if self.panes.is_empty() {
            return 0;
        }
        let c = self.current.min(self.panes.len() - 1);
        // A sequence — or one still discovering, whose length is briefly 1: it
        // owns the transport as soon as it is focused, so stepping it discovers
        // forward instead of moving a timeline it doesn't follow.
        let p = &self.panes[c];
        if !p.sync_temporal && (p.media.frame_count() > 1 || !p.media.at_end()) {
            return c;
        }
        self.loop_control()
    }

    /// Whether the transport drives a pane's **own** playhead rather than the
    /// shared timeline. When it does, only that pane moves: the synced panes hold
    /// on `shared_frame` and every other unsynced pane stays where it was parked.
    pub(super) fn transport_own(&self) -> bool {
        self.panes
            .get(self.transport())
            .is_some_and(|p| !p.sync_temporal)
    }

    /// The playhead the transport reads and writes — the driven pane's own frame
    /// when unsynced, else the shared timeline.
    pub(super) fn transport_frame(&self) -> usize {
        let t = self.transport();
        if self.transport_own() {
            self.panes[t].frame
        } else {
            self.shared_frame
        }
    }

    /// Where a frame step starts from: the frame a pending seek is heading to
    /// (so repeated steps accumulate while it catches up), else the
    /// transport's playhead. A pending seek rides the shared timeline, so it
    /// doesn't apply when an unsynced pane owns the transport.
    pub(super) fn step_origin(&self) -> usize {
        match self.pending_seek {
            Some(t) if !self.transport_own() => t,
            _ => self.transport_frame(),
        }
    }

    /// Move the transport's playhead (see [`transport_frame`](Self::transport_frame)).
    pub(super) fn set_transport_frame(&mut self, f: usize) {
        let t = self.transport();
        if self.transport_own() {
            self.panes[t].frame = f;
        } else {
            self.shared_frame = f;
        }
    }

    /// Length of the timeline the transport shows: the driven pane's own.
    /// Identical to `timeline_len()` unless an unsynced pane owns the transport.
    pub(super) fn transport_len(&self) -> usize {
        self.panes
            .get(self.transport())
            .map(|p| p.media.frame_count())
            .unwrap_or(1)
            .max(1)
    }

    /// Whether the transport-driven media's true end is known (its `at_end`).
    pub(super) fn transport_at_end(&self) -> bool {
        self.panes
            .get(self.transport())
            .is_none_or(|p| p.media.at_end())
    }

    /// Which frame of pane `idx` timeline position `t` shows. `frame_disp`'s rule
    /// (synced panes track `t` and hold on their last frame, unsynced ones stay on
    /// their own), **except** for the pane that owns the transport: its own
    /// playhead *is* the timeline, so it tracks `t` directly. Used by anything
    /// that maps a timeline position onto a pane — staging and the hover preview.
    pub(super) fn frame_at_timeline(&self, idx: usize, t: usize) -> usize {
        let count = self.panes[idx].media.frame_count().max(1);
        if self.transport_own() && idx == self.transport() {
            return t.min(count - 1);
        }
        crate::tone::synced_index(
            t,
            count,
            self.panes[idx].sync_temporal,
            self.panes[idx].frame,
            self.time_map(idx).map(|m| &**m),
        )
    }

    /// Length of the shared timeline: the loop-driving sequence drives the loop.
    /// Other synced sequences clamp/hold against this length.
    pub(super) fn timeline_len(&self) -> usize {
        self.panes
            .get(self.loop_control())
            .map(|p| p.media.frame_count())
            .unwrap_or(1)
            .max(1)
    }

    /// The length and end-state **playback** paces itself against: the shared
    /// timeline (`timeline_len` / `current_at_end`), held back by any *other*
    /// on-screen synced sequence that is **still discovering** and hasn't reached
    /// the timeline yet.
    ///
    /// Holding at the slowest frontier keeps every pane on the same frame: a
    /// pane discovers only as fast as it decodes, and `frame_disp` would clamp
    /// it to its last discovered frame while the others ran on. A shorter but
    /// fully-discovered sequence doesn't hold anything back; it rests on its
    /// last frame while the timeline plays on — and neither does a still-
    /// discovering one that already reaches past the timeline (see
    /// [`limit_by_frontiers`]).
    pub(super) fn playback_limit(&self) -> (usize, bool) {
        let len = self.transport_len();
        let at_end = self.transport_at_end();
        // An unsynced pane owning the transport plays *alone* — no other pane's
        // frontier can hold it back, since no other pane advances with it.
        if self.transport_own() {
            return (len, at_end);
        }
        let ctrl = self.loop_control();
        let frontiers = self.displayed_indices().into_iter().filter_map(|i| {
            let p = &self.panes[i];
            // An errored pane has stopped discovering — don't stall playback on a
            // frontier that will never move.
            let discovering =
                i != ctrl && p.sync_temporal && !p.media.at_end() && p.error.is_none();
            let known = p.media.frame_count().max(1);
            discovering.then(|| self.time_map(i).map_or(known, |m| m.reach(known).max(1)))
        });
        limit_by_frontiers(len, at_end, frontiers)
    }

    /// Jump the shared timeline to `target`. Within the discovered length this is
    /// instant. Past the frontier of a still-discovering sequence it arms a
    /// `pending_seek` so `drive_seek` rides the frontier as fast as it can — with
    /// the panes frozen (see `refresh_textures`) so none of the intervening frames
    /// are ever rendered — then snaps to `target`.
    pub(super) fn seek_to(&mut self, target: usize) {
        if self.panes.is_empty() {
            return;
        }
        self.playback.prefetch = None; // a jump abandons any in-flight playback step
        self.times.restored = None;
        let len = self.timeline_len();
        if target < len {
            self.pending_seek = None;
            self.shared_frame = target;
        } else if self.current_at_end() {
            // Past a fully-discovered end: clamp to the last real frame.
            self.pending_seek = None;
            self.shared_frame = len.saturating_sub(1);
        } else {
            // Beyond the frontier: discover forward without drawing each step.
            self.playback.playing = false;
            self.pending_seek = Some(target);
        }
    }

    /// Seek whatever the transport drives (`transport`) to `target`: the pane's
    /// own playhead when an unsynced pane owns it, else the shared timeline via
    /// [`seek_to`](Self::seek_to). A pane-own seek clamps to the discovered
    /// frontier rather than arming a `pending_seek` — `pending_seek`/`drive_seek`
    /// ride the *shared* timeline — so a target past the end waits for
    /// `ensure_lookahead` to discover it instead of riding it blind.
    pub(super) fn transport_seek(&mut self, target: usize) {
        if !self.transport_own() {
            self.seek_to(target);
            return;
        }
        let t = self.transport();
        self.playback.prefetch = None; // a jump abandons any in-flight playback step
        self.pending_seek = None;
        let len = self.panes[t].media.frame_count().max(1);
        self.panes[t].frame = target.min(len - 1);
    }

    /// Seek the timeline to `target` (0-based, as the frame readout commits it),
    /// trying a **fast jump** first and falling back to the ordinary discovery.
    /// A target already inside the known length (or past a fully-known end) just
    /// routes through `seek_to`. Otherwise, on the timeline-driving media, it
    /// validates + decodes `target` at its predicted file position and grows the
    /// known length through it in one step (`media::fast_jump`) — never riding or
    /// decoding the frames in between — then jumps there. If the prediction can't
    /// be made or doesn't validate, `seek_to` arms `pending_seek` and rides the
    /// frontier to `target`.
    pub(super) fn do_fast_jump(&mut self, target: usize) {
        let i = self.transport();
        let Some(pane) = self.panes.get_mut(i) else {
            return;
        };
        if target >= pane.media.frame_count()
            && !pane.media.at_end()
            && media::fast_jump(&mut pane.media, target).is_ok()
        {
            let clock = self.clock;
            self.panes[i].media.touch(target, clock);
        }
        // Within the known length now (fast jump landed it), or the fast path
        // didn't apply / failed — either way the seek does the right thing:
        // an instant jump when known, else riding the frontier the old way.
        self.transport_seek(target);
    }

    /// Whether the timeline-driving media's true end is known. Until it is, the
    /// timeline holds at the last discovered frame rather than wrapping early.
    pub(super) fn current_at_end(&self) -> bool {
        self.panes
            .get(self.loop_control())
            .is_none_or(|p| p.media.at_end())
    }

    /// Any loaded media has more than one (discovered) frame — i.e. there is a
    /// sequence to play, so the transport bar should be shown.
    pub(super) fn any_sequence(&self) -> bool {
        self.panes.iter().any(|p| p.media.frame_count() > 1)
    }

    /// The inclusive `[lo, hi]` frame window playback loops over, clamped to the
    /// current known length `len`. `loop_range == None` → the whole sequence.
    pub(super) fn loop_bounds(&self, len: usize) -> (usize, usize) {
        let last = len.saturating_sub(1);
        match self.playback.loop_range {
            Some((lo, hi)) => {
                let hi = hi.min(last);
                (lo.min(hi), hi)
            }
            None => (0, last),
        }
    }

    /// The loop window ends on the sequence's last frame — none set, or one
    /// whose end is left open (`usize::MAX`) — so its `hi` is only the
    /// frontier until the real end is known, and follows it as it grows.
    pub(super) fn loop_to_end(&self) -> bool {
        self.playback
            .loop_range
            .is_none_or(|(_, hi)| hi == usize::MAX)
    }

    /// Start the loop window at `f`, its end left as it was: an open end
    /// stays open (following the sequence's last frame), and one before `f`
    /// opens. A window from 0 to the end is no window at all.
    pub(super) fn set_loop_start(&mut self, f: usize) {
        let hi = match self.playback.loop_range {
            Some((_, hi)) if hi >= f => hi,
            _ => usize::MAX,
        };
        self.playback.loop_range = (f > 0 || hi != usize::MAX).then_some((f, hi));
    }

    /// Put one end of the loop window on the transport's playhead (the frame
    /// bar's `[` / `]` buttons and their shortcuts). The other end stays,
    /// unless the playhead is past it — then it goes to that end of the
    /// sequence (an open end for `[`, which follows the last frame as it is
    /// discovered). The same range a drag of the bracket to the playhead sets.
    pub(super) fn loop_here(&mut self, start: bool) {
        let len = self.transport_len();
        let last = len.saturating_sub(1);
        let f = self.transport_frame().min(last);
        if start {
            self.set_loop_start(f);
            return;
        }
        let (lo, _) = self.loop_bounds(len);
        self.playback.loop_range = Some((if f < lo { 0 } else { lo }, f));
    }

    /// Keep `control` in range. The Control pane may be **any** media (it is the
    /// shared clip-bounds source); only a sequence drives the loop, which
    /// `loop_control` derives — so this no longer repoints Control onto a
    /// sequence.
    pub(super) fn ensure_control(&mut self) {
        if self.panes.is_empty() {
            self.control = 0;
            return;
        }
        self.control = self.control.min(self.panes.len() - 1);
    }

    /// Bring every pane's **Scale** target in line with its toggle and the
    /// Control media's (own) size — run each update, so switching the Control,
    /// reloading it, or re-levelling a JPEG 2000 Control carries the scaled panes
    /// along. `set_scale_to` no-ops when nothing changed; a pane whose target did
    /// change now holds frames of a new size, so everything derived from the old
    /// ones is dropped, as a JPEG 2000 re-level does (`relevel_jp2_panes`).
    pub(super) fn sync_scales(&mut self) {
        let Some(ctrl) = self.panes.get(self.control).map(|p| p.media.native_size()) else {
            return;
        };
        for i in 0..self.panes.len() {
            let fit = (self.panes[i].scale && i != self.control).then_some(ctrl);
            if !self.panes[i].media.set_scale_to(fit) {
                continue;
            }
            self.frames_changed(i, false);
            // A synced pane shares the Control's image space, which scaling onto
            // it is the point of — so only a pane with its own view re-fits.
            if !self.panes[i].sync_spatial {
                self.panes[i].transform.needs_fit = true;
            }
        }
    }

    /// Pixel size of pane `i` if it can serve as an overlay source — i.e. its
    /// current frame is **single-channel** (a boolean mask or a grayscale image /
    /// sequence) or **colour** (RGB, tinting with its own colours and keying
    /// `(0, 0, 0)` out as transparent). `None` if the frame isn't resident yet.
    pub(super) fn overlay_source_size(&self, i: usize) -> Option<[usize; 2]> {
        let fr = self.shown_frame(i)?;
        (fr.channels == 1 || fr.color_channels() == 3).then_some(fr.size)
    }

    /// Whether pane `i`'s current frame is a **colour** overlay source (RGB). Such
    /// a source paints its own colours, so the Overlay row hides the tint picker
    /// for it and only the opacity applies (§9).
    pub(super) fn overlay_src_is_color(&self, i: usize) -> bool {
        self.shown_frame(i)
            .is_some_and(|fr| fr.color_channels() == 3)
    }

    /// How far the full-width global bars intrude into a cell's top and bottom
    /// edges. A pane header/footer flush to a window edge would be painted over
    /// by the toolbar / frame bar covering that edge; pushing it in by the bar's
    /// height stacks the two adjacently instead. Only cells touching the central
    /// area's top/bottom edge are affected; interior grid rows get `(0, 0)`.
    pub(super) fn chrome_insets(&self, cell: Rect) -> (f32, f32) {
        if !self.show_chrome {
            return (0.0, 0.0);
        }
        let a = self.full_area;
        let top = if cell.min.y <= a.min.y + 0.5 {
            self.toolbar_h
        } else {
            0.0
        };
        let bot = if cell.max.y >= a.max.y - 0.5 {
            self.framebar_h
        } else {
            0.0
        };
        (top, bot)
    }

    /// `cell` less the strips the full-width global bars cover
    /// (`chrome_insets`), the footer above them and, with `header`, the pane's
    /// own header bar below them: where a fitted image can show every pixel.
    /// (A/B has no pane header, but its shared footer is there all the same.)
    pub(super) fn unobscured(&self, cell: Rect, header: bool) -> Rect {
        let (mut top, mut bot) = self.chrome_insets(cell);
        if self.show_chrome {
            bot += FOOTER_H;
            if header {
                top += HEADER_H;
            }
        }
        Rect::from_min_max(
            Pos2::new(cell.min.x, cell.min.y + top),
            Pos2::new(cell.max.x, cell.max.y - bot),
        )
    }

    /// Pixel size of the frame actually on screen for pane `i`. Pages in a
    /// sequence may differ in resolution, so this follows the **committed
    /// texture's** frame, not the target: while navigating to a not-yet-decoded
    /// frame the pane keeps showing its last committed frame (the lock-step
    /// commit, §7), and its geometry/readout keep that frame's size until the new
    /// one commits — so a differently sized page never briefly appears at the
    /// page-0 fallback size while it decodes. Before the first commit, fall back to
    /// the resident target frame's own size, then the page-0 size.
    pub(super) fn disp_size(&self, i: usize) -> [usize; 2] {
        if let Some(t) = &self.panes[i].tex.front {
            return t.size;
        }
        let f = self.frame_disp(i);
        self.panes[i]
            .media
            .resident(f)
            .map(|fr| fr.size)
            .unwrap_or_else(|| self.panes[i].media.size())
    }

    pub(super) fn visible_indices(&self) -> Vec<usize> {
        (0..self.panes.len())
            .filter(|&i| self.panes[i].visible)
            .collect()
    }

    /// The visible pane nearest `from` by index distance (lower index wins a
    /// tie), or `None` when every pane is hidden.
    fn nearest_visible(&self, from: usize) -> Option<usize> {
        (0..self.panes.len())
            .filter(|&i| self.panes[i].visible)
            .min_by_key(|&i| (from.abs_diff(i), i))
    }

    /// If the focused pane (`current`) is hidden, move focus to the nearest
    /// still-shown media. Called right after a pane is hidden so the selection
    /// doesn't stay on a media that's no longer on screen; a no-op when the
    /// current pane is still visible or nothing is visible.
    pub(super) fn reselect_if_hidden(&mut self) {
        if self.panes.get(self.current).is_some_and(|p| p.visible) {
            return;
        }
        if let Some(i) = self.nearest_visible(self.current) {
            self.current = i;
        }
    }

    /// Focus media `i`. Already in Single view, the switch is deferred to the
    /// commit that has `i`'s texture for the shown frame ready
    /// (`pending_current`) — immediate for a synchronous render, a frame or two
    /// later for an operator pane — so the old media stays up until then instead
    /// of `i` flashing whatever frame it last rendered.
    pub(super) fn focus_media(&mut self, i: usize) {
        if self.mode == Mode::Single && i != self.current {
            self.pending_current = Some(i);
        } else {
            self.current = i;
            self.pending_current = None;
        }
    }

    /// Panes whose image is actually on screen right now, given the current mode:
    /// Single shows only `current`, Grid the visible cells, A/B the two slots.
    /// Used to gate background decode (lookahead) so loaded-but-hidden sequences
    /// don't keep decoding and starving the pane the user is looking at.
    pub(super) fn displayed_indices(&self) -> Vec<usize> {
        if self.panes.is_empty() {
            return Vec::new();
        }
        let n = self.panes.len();
        match self.mode {
            Mode::Single => vec![self.current.min(n - 1)],
            Mode::Grid => self.visible_indices(),
            Mode::Ab => {
                let a = self.slot_a.min(n - 1);
                let b = self.slot_b.min(n - 1);
                if a == b {
                    vec![a]
                } else {
                    vec![a, b]
                }
            }
        }
    }

    /// The resident-frame memory ceiling in bytes, from the configured budget
    /// (at least 1 MiB so eviction always has a target below the total).
    pub(super) fn cache_budget_bytes(&self) -> usize {
        self.config.cache_budget_mb.max(1) * 1024 * 1024
    }

    /// Roughly how many **timeline positions** the cache budget holds, counting
    /// one frame from *every* open media. `None` until something is resident.
    ///
    /// The sum, not the largest, because that is how the cache is actually
    /// consumed: panes are synced, so advancing the timeline pulls in a frame per
    /// media at once, and a position isn't cached unless all of them are. With
    /// four 32 MB sequences open, a budget that looks like "48 frames" against the
    /// biggest one really holds 12 positions.
    ///
    /// Surfaced next to the Settings slider because the budget is meaningless in
    /// the abstract: at 32 MB a frame — an ordinary 4096² 16-bit page — the
    /// default 1.5 GiB holds only ~48 of them, so scrubbing or multi-pane
    /// playback evicts and re-reads constantly. That re-read is the expensive
    /// kind on a network mount (§15): serving a frame from cache is roughly ten
    /// times faster than fetching it again, and it costs a shared link nothing.
    pub(super) fn cache_budget_frames(&self) -> Option<usize> {
        let per_position: usize = (0..self.panes.len())
            .filter_map(|i| self.shown_frame(i))
            .map(|f| f.byte_len())
            .sum();
        if per_position == 0 {
            return None;
        }
        Some((self.cache_budget_bytes() / per_position).max(1))
    }

    /// What the JPEG 2000 detail budget did to the open images, for the
    /// Settings row: the coarsest level any pane landed on and the native size
    /// it came from. `None` when no JPEG 2000 image is open, so the note is
    /// simply absent rather than saying "n/a".
    pub(super) fn jp2_level_note(&self) -> Option<String> {
        let (level, native) = self
            .panes
            .iter()
            .filter_map(|p| p.media.jp2_level())
            .max_by_key(|(level, _)| *level)?;
        Some(if level == 0 {
            t!("settings.jp2_detail_whole").into_owned()
        } else {
            let [w, h] = crate::media::jp2::level_size(native, level);
            t!(
                "settings.jp2_detail_level",
                div = 1usize << level,
                w = w,
                h = h
            )
            .into_owned()
        })
    }

    /// Human-readable size of one timeline position — the frames counted by
    /// [`Self::cache_budget_frames`], summed across the open media.
    pub(super) fn frame_size_label(&self) -> String {
        let bytes: usize = (0..self.panes.len())
            .filter_map(|i| self.shown_frame(i))
            .map(|f| f.byte_len())
            .sum();
        let mb = bytes as f64 / (1024.0 * 1024.0);
        if mb >= 10.0 {
            format!("{mb:.0} MiB")
        } else {
            format!("{mb:.1} MiB")
        }
    }

    /// Persist the config shortly after it stops changing — Settings has no Save
    /// button, so every edit is written for you. The widgets edit `config` in
    /// place, so a change is noticed by comparing against `seen_config`; each one
    /// re-arms the deadline, and only when it expires (and the value really
    /// differs from what's on disk) is the JSON written. That debounce is the
    /// point: dragging a slider would otherwise write the file on every frame.
    fn autosave_config(&mut self, ctx: &egui::Context, now: f64) {
        // A windowless export applies its command's settings to `config`; they
        // belong to that one run, not to the user's saved settings.
        if self.headless {
            return;
        }
        if self.config != self.seen_config {
            self.seen_config = self.config.clone();
            self.autosave_at = Some(now + CONFIG_AUTOSAVE_DEBOUNCE);
        }
        let Some(at) = self.autosave_at else { return };
        if now < at {
            // Wake up to write it even if nothing else asks for a repaint.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(at - now));
            return;
        }
        self.autosave_at = None;
        if self.config != self.saved_config {
            self.config.save();
            self.saved_config = self.config.clone();
            self.status.set(t!("status.settings_saved"));
        }
    }

    // ---- statistics region ----------------------------------------------

    /// Set (or clear) the shared image-space stats region. Bumps `stats_gen` so
    /// cached stats recompute; clearing also drops region-tone off every pane.
    /// A region-tone pane re-derives its bounds via `tone_sig` (which folds in
    /// `stats_gen`), so no texture is nulled.
    pub(super) fn set_stats_region(&mut self, reg: Option<Rect>) {
        self.stats_region = reg;
        self.stats_gen = self.stats_gen.wrapping_add(1);
        if reg.is_none() {
            // A move / resize in flight has nothing left to commit to.
            self.stats_edit.resize = None;
            self.stats_edit.grab = None;
        }
        for p in &mut self.panes {
            if reg.is_none() && p.region_tone {
                p.region_tone = false;
            }
        }
    }

    /// Move the stats region to `reg` without dropping what the panes show of
    /// it: like a zone being dragged, the chips and tables keep the last
    /// statistics until the new zone's land (the Pipette's moves and resizes).
    pub(super) fn move_stats_region(&mut self, reg: Rect) {
        self.stats_region = Some(reg);
        self.stats_gen = self.stats_gen.wrapping_add(1);
    }

    /// Turn region-driven tone on/off for every pane at once (the button is a
    /// single control replicated across panes).
    pub(super) fn apply_region_tone(&mut self, on: bool) {
        for p in &mut self.panes {
            p.region_tone = on;
        }
    }

    /// The fixed pre-draw pipeline: reconcile live config (UI scale is applied
    /// by the caller), pump the decode / render pools, run input & playback,
    /// discover length, enforce the cache budget, reload watched panes and
    /// recompute Compute panes, then stage & lock-step-commit the on-screen
    /// textures. Runs before any drawing so the textures reflect settled state.
    fn tick(&mut self, ctx: &egui::Context) {
        self.clock = self.clock.wrapping_add(1);

        // The window is NOT created maximized: on Windows winit applies
        // `with_maximized` at creation with `ShowWindow(SW_MAXIMIZE)`, showing
        // the still-unpainted window as a white flash (and Linux/Wayland
        // frequently ignores the builder flag anyway). Instead the window is
        // created hidden at (clamped) monitor size, eframe shows it after the
        // first painted frame, and this command — processed after that frame
        // is painted and swapped — maximizes it. Shrinking to the work area
        // exposes no unpainted region, so nothing white is ever presented.
        if self.clock == 1 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }

        // Uncloak the window (created cloaked in `new` — see there) on the
        // third frame: frame 1 was painted and swapped at the (clamped)
        // monitor size with the maximize applied after it, frame 2 painted and
        // swapped at the final maximized size — so the surface now holds a
        // real full-size frame and revealing the window can never show white.
        // The repaint requests keep those first frames coming even when the
        // app would otherwise go idle.
        #[cfg(windows)]
        if self.clock < 3 {
            ctx.request_repaint();
        } else if let Some(hwnd) = self.cloaked_hwnd.take() {
            platform::set_cloak(hwnd, false);
        }

        // Resize both shared pools if the CPU budget changed. In-flight rayon
        // jobs finish on the pool they started on (`cpu::set_budget`).
        if self.config.cpu_budget != self.cpu_budget_active {
            crate::cpu::set_budget(self.config.cpu_budget);
            let threads = self.resolve_decode_threads();
            self.work.rebuild_decoder(threads, ctx);
            self.cpu_budget_active = self.config.cpu_budget;
        }

        // A changed JPEG 2000 detail budget re-levels the open panes. Cheap
        // because each such pane kept its codestream (`media::jp2`): this is a
        // decode, not a file read — which is the whole reason the bytes are held.
        if self.config.jp2_max_mp != self.jp2_max_mp_active {
            self.jp2_max_mp_active = self.config.jp2_max_mp;
            self.relevel_jp2_panes();
        }

        // Auto-load the proprietary operator libraries when the configured folder
        // changes (edited/pasted/Browsed in Settings), so a corrected path applies
        // without a restart. `load_cpp_libs` only *adds* a not-yet-loaded library
        // (never unloads one — safe against live render/export instances) and no-ops
        // when nothing new loads, so retrying per distinct path value is harmless.
        if self.config.cpp_lib_dir != self.cpp_dir_active {
            self.cpp_dir_active = self.config.cpp_lib_dir.clone();
            self.load_cpp_libs();
        }

        // Toggling "force operators on non-uint16" changes which panes run an
        // operator, so everything re-renders under the new gate.
        if self.config.force_ops_non_u16 != crate::imageproc::force_non_u16() {
            crate::imageproc::set_force_non_u16(self.config.force_ops_non_u16);
            self.drop_all_renders();
        }
        // Which build the operators run on is part of every pane's tone
        // signature (`Ops::gpu`), so a flip re-renders on its own.
        crate::imageproc::set_gpu_operators(self.config.gpu_operators);

        self.poll_opening();
        self.pump_decoder();
        self.pump_render(ctx);
        self.pump_stats();
        self.pump_offset_scans(); // apply finished background offset scans
        self.pump_dai(); // attach DAI found beside newly opened / reloaded media
        self.pump_layers(); // install layers read
        self.pump_plugin_layers(ctx); // and what plugins drew of theirs
        self.drain_channel(ctx); // an agent's requests (§19.4)
        self.refresh_times(); // before anything steps the timeline
        self.refresh_dai_filter(); // likewise
        self.sync_probes();
        self.handle_input(ctx);
        self.advance_playback(ctx);
        self.drive_seek();

        // Discover sequence length lazily: eager "Load all" batches drive to the
        // end, otherwise just keep one page ahead of the cursor.
        self.drive_eager();
        self.ensure_lookahead();
        self.prefetch_playback();
        self.poll_decoding_all();
        self.enforce_cache_budget();
        // After eviction, so the global clips count what is in memory now.
        self.drive_global_clips();

        // Clamp `control` into range, then clamp the shared timeline to the
        // loop-driving sequence.
        self.ensure_control();
        self.sync_scales();
        let tl = self.timeline_len();
        if self.shared_frame >= tl {
            self.shared_frame = tl - 1;
        }
        // A pre-render target can't outrun the (possibly just-clamped) length of
        // the timeline it belongs to — the transport's, which is the shared one
        // unless an unsynced pane owns it.
        let ttl = self.transport_len();
        if self.playback.prefetch.is_some_and(|f| f >= ttl) {
            self.playback.prefetch = None;
        }

        // Auto-reload watched panes whose source files changed and settled. Runs
        // before `refresh_textures` (like the compute recompute) so a reloaded
        // frame re-renders and commits in step rather than flashing.
        self.poll_watches(ctx.input(|i| i.time));
        // Layer files rewritten (an algorithm run again, an agent's marks) are
        // read again once settled; the media stays as it is.
        self.poll_layer_watches(ctx.input(|i| i.time));

        // Recompute Compute panes *before* staging textures: a compute button
        // click (deferred to here) and any auto-refresh replace the pane's frame
        // data, so doing it now lets the fresh result re-render and commit in the
        // same lock-step group as the other panes below (`recompute_pane` keeps
        // the last texture via `render_gen`, so the pane is never drawn black).
        // By pane id: a pane removed in between must not recompute its successor.
        if let Some(id) = self.pending_recompute.take() {
            if let Some(i) = self.panes.iter().position(|p| p.id == id) {
                self.recompute_pane(i);
            }
        }
        // Install the Compute results that landed, auto-refresh Compute panes
        // whose inputs advanced (e.g. during playback) and queue the generated
        // sequences' frames — all computed on the Compute worker, whose
        // landings wake the UI.
        self.refresh_auto_compute();

        // Timeline hover preview: act on what the scrubber recorded last frame,
        // then clear the record so it stays `None` whenever the pointer is off
        // the track — or the frame bar isn't drawn at all (see `preview`).
        self.drive_preview(ctx);
        self.preview.hover = None;

        // Stage the on-screen panes' textures and, when they're all ready, flip
        // them (and commit a playback step) together. Runs last so it sees the
        // settled frame/tone state, just before drawing reads the textures.
        self.refresh_textures(ctx);

        // The regions themselves were staged with the bases above; all that is
        // left is holding the region cache inside its byte budget.
        self.enforce_region_budget();
    }

    /// The centred modal popups drawn on top of everything: the per-app error
    /// notice, the non-error warning, and the ">SEQ_WARN_LIMIT sequences"
    /// resource confirmation (the media wait in `pending_open`; confirming
    /// adds them, declining quits).
    fn draw_modals(&mut self, ctx: &egui::Context) {
        if let Some(msg) = &self.error_popup {
            if notice(ctx, &t!("modal.error"), msg) {
                self.error_popup = None;
                if self.quit_on_dismiss && self.panes.is_empty() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if let Some(msg) = &self.warn_popup {
            if notice(ctx, &t!("modal.warning"), msg) {
                self.warn_popup = None;
            }
        }

        // Resource warning before opening more than `SEQ_WARN_LIMIT` sequences.
        // The media are already loaded (cheaply) and held in `pending_open`;
        // confirming adds them, declining quits the app.
        if self.headless {
            if let Some(batch) = self.pending_open.take() {
                self.commit_open(batch);
            }
        }
        if self.pending_open.is_some() {
            let existing = self.panes.iter().filter(|p| p.media.is_sequence()).count();
            let opening = self
                .pending_open
                .as_ref()
                .map(|b| b.iter().filter(|it| it.is_sequence()).count())
                .unwrap_or(0);
            let total = existing + opening;
            let mut decision: Option<bool> = None; // Some(true)=open, Some(false)=quit
            egui::Window::new(t!("modal.many_sequences"))
                .fade_in(false)
                .fade_out(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(t!("modal.many_sequences_body", n = total));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button(t!("modal.open_anyway")).clicked() {
                            decision = Some(true);
                        }
                        if ui.button(t!("modal.quit")).clicked() {
                            decision = Some(false);
                        }
                    });
                });
            match decision {
                Some(true) => {
                    if let Some(batch) = self.pending_open.take() {
                        self.commit_open(batch);
                    }
                }
                Some(false) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                None => {}
            }
        }
    }

    /// Drain the deferred pane-lifecycle actions queued during the draw
    /// (remove / reload / reload-all / create-Compute), which mustn't mutate
    /// `panes` mid-draw.
    fn apply_deferred(&mut self, _ctx: &egui::Context) {
        for action in std::mem::take(&mut self.deferred) {
            match action {
                Deferred::Remove(i) => self.remove_media(i),
                Deferred::Reload(i) => self.reload(i),
                Deferred::ReloadAll => self.reload_all(),
                Deferred::CreateCompute => self.add_compute_pane(),
            }
        }
    }
}

impl eframe::App for CimApp {
    /// Don't persist egui memory across runs: every launch starts from defaults
    /// (panels centered, groups at their default open/closed state), while moves
    /// still stick for the life of the process. Reopening resets to the defaults.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // The previous frame's eframe CPU time covers its update *and* the
        // paint after it (tessellation, texture uploads, draw — not the swap
        // that waits for the display), so the difference is the paint.
        if crate::debug::enabled() {
            if let (Some(total), Some(update)) = (frame.info().cpu_usage, self.metrics.frame.last())
            {
                let paint = (f64::from(total) * 1e3 - update).max(0.0);
                self.metrics.paint.record_value(paint);
                // The interval since the last update began, and what of it
                // neither that update nor its paint took: the swap.
                let now = std::time::Instant::now();
                if let Some(at) = self.update_at {
                    let dt = now.duration_since(at).as_secs_f64();
                    if dt < crate::debug::INTERVAL_MAX {
                        self.metrics.interval.record_value(dt * 1e3);
                        let present = dt * 1e3 - update - paint;
                        self.metrics.present.record_value(present.max(0.0));
                    }
                }
                self.update_at = Some(now);
                // `uploaded_last` is still that frame's: set at its end.
                if self.uploaded_last > 0 {
                    self.metrics.paint_upload.record_value(paint);
                } else {
                    self.metrics.paint_idle.record_value(paint);
                }
            }
        }
        self.frame(ui);
    }
}

impl CimApp {
    /// One update of the whole app: tick, draw, deferred actions, export
    /// polling, repaint pacing. Shared by the window (`ui`) and the
    /// windowless export (`headless`), which drives it on a bare context.
    /// Most of the app draws through the context (Areas, Windows); only the
    /// central panel goes into the root `Ui`.
    pub(super) fn frame(&mut self, root: &mut egui::Ui) {
        let ctx = &root.ctx().clone();
        // Whole-update CPU cost (CIM_DEBUG profiler); recorded at the end.
        let frame_start = crate::debug::enabled().then(std::time::Instant::now);

        // Global UI scale (buttons/text).
        let scale = self.config.ui_scale.clamp(0.5, 3.0);
        if (ctx.zoom_factor() - scale).abs() > 1e-3 {
            ctx.set_zoom_factor(scale);
        }
        // Pixel grid used to snap grid cell edges (see `grid_cells`).
        self.ppp = ctx.pixels_per_point();

        self.tick(ctx);

        // Expire a transient status notification after `STATUS_TTL`; wake up to
        // clear it even when the app is otherwise idle.
        let now = ctx.input(|i| i.time);
        if let Some(remaining) = self.status.tick(now, STATUS_TTL) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        }
        self.autosave_config(ctx, now);

        // The toolbar and frame bar are floating overlays (anchored Areas, in a
        // layer above the central panel), not layout panels — so showing or
        // hiding them, `Action::ToggleChrome`, never reflows the images, which
        // always span the whole window. They're drawn **before** the central
        // panel so their measured heights are available while the panes lay out
        // (see `chrome_insets`); the layer order still paints them on top.
        self.toolbar_h = 0.0;
        self.framebar_h = 0.0;
        if self.show_chrome {
            // A hairline border round the bar; since each bar spans the full
            // width and is flush to a window edge, only its inner edge shows.
            let frame = egui::Frame::side_top_panel(&ctx.global_style())
                .stroke(Stroke::new(1.0_f32, CHROME_BORDER));
            let m = frame.inner_margin;
            let full_w = ctx.content_rect().width() - m.sum().x;
            // Toolbar, floating over the top edge.
            let tb = egui::Area::new(egui::Id::unique("toolbar_overlay"))
                .fade_in(false)
                .anchor(Align2::LEFT_TOP, Vec2::ZERO)
                .show(ctx, |ui| {
                    frame.show(ui, |ui| {
                        // Pin to exactly the screen width (min *and* max): a bare
                        // `min_width` lets a wide row (e.g. a large frame count in
                        // the frame bar) expand the ui past the screen, which then
                        // pushes the full-width scrubber — sized to `available_width`
                        // — off the right edge.
                        ui.set_width(full_w);
                        ui.add_space(4.0);
                        self.draw_toolbar(ui);
                        ui.add_space(0.5);
                    });
                });
            self.toolbar_h = tb.response.rect.height();

            // Full-width transport bar, floating over the bottom edge. Shown
            // whenever any loaded media is a sequence (not just the focused
            // one), so selecting a still doesn't drop the bar. It follows the
            // `control` sequence.
            if self.any_sequence() {
                let fb = egui::Area::new(egui::Id::unique("framebar_overlay"))
                    .fade_in(false)
                    .anchor(Align2::LEFT_BOTTOM, Vec2::ZERO)
                    .show(ctx, |ui| {
                        frame.show(ui, |ui| {
                            ui.set_width(full_w); // pinned; see the toolbar note above
                            ui.add_space(4.0);
                            self.draw_frame_bar(ui);
                            ui.add_space(4.0);
                        });
                    });
                self.framebar_h = fb.response.rect.height();
            }
            self.draw_rail(ctx);
            self.announce_agent();
            self.draw_notice(ctx);
        }

        // The hover preview sits above the scrubber, in a foreground layer, so it
        // floats over the images rather than being clipped to the frame bar.
        // Drawn after it, since `draw_scrubber` is what records the hover.
        self.draw_preview(ctx);

        // The image area always spans the whole window; the bars above overlay
        // its top/bottom edges.
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(root, |ui| {
                // Under the open overlay the panes would only be drawn unseen.
                if self.overlay != overlay::Overlay::Open {
                    self.draw_central(ui, ctx);
                }
            });
        self.show_overlay(ctx);

        if self.show_manager {
            self.draw_manager(ctx);
        }
        if self.show_transform {
            self.draw_transform_panel(ctx);
        }
        // The Probe panel follows the tool, and opens on a fresh line's release.
        self.track_probe();
        if self.probe.show {
            self.draw_probe_panel(ctx);
        }
        if self.export.show {
            self.draw_export(ctx);
        }
        if self.show_settings {
            self.draw_settings(ctx);
        }
        if self.show_viewcmd {
            self.draw_viewcmd(ctx);
        }
        if self.show_help {
            self.draw_help(ctx);
        }
        if self.dai_panel.show {
            self.draw_dai_panel(ctx);
        }
        if self.show_layers {
            self.draw_layers_panel(ctx);
        }
        if self.chats.show {
            self.draw_agent_panel(ctx);
        }
        if self.show_debug {
            self.draw_debug(ctx);
        }
        self.draw_probe_menu(ctx);

        self.draw_modals(ctx);
        self.apply_deferred(ctx);

        // Encode one frame per frame while an export is running.
        if self.export.run.is_some() || self.export.cancel {
            self.export_tick();
        }

        self.uploaded_last = std::mem::take(&mut self.uploaded_now);
        if let Some(t) = frame_start {
            self.metrics.frame.record(t.elapsed());
            self.metrics
                .uploaded
                .record_value(self.uploaded_last as f64 / (1 << 20) as f64);
            // A debug window with live timings should refresh even when idle.
            if self.show_debug {
                ctx.request_repaint_after(DECODE_POLL);
            }
        }

        // Pace repaints to what's actually happening rather than busy-spinning
        // at monitor rate (pure waste over VNC): playback wakes per frame,
        // pending background work polls slowly, idle requests nothing.
        if self.playback.playing {
            let step = self.step_secs();
            let wait = if self.playback.prefetch.is_some() {
                // A step is staged, waiting for the render-gated commit. The
                // decode / render worker wakes us the instant it lands (see the
                // pools' `request_repaint`), so we don't wait a whole frame
                // interval here — just set a slow fallback rather than busy-spin
                // if the commit is slow.
                DECODE_POLL
            } else {
                // Wake when the *next* frame is due, not a fixed `step` later:
                // a gate may already have consumed part of the interval.
                let remaining = (step - self.playback.accum).clamp(MIN_PLAY_WAIT, 0.1);
                std::time::Duration::from_secs_f32(remaining)
            };
            ctx.request_repaint_after(wait);
        } else if self.pending_seek.is_some() || (0..self.panes.len()).any(|i| self.catching_up(i))
        {
            // Actively riding the frontier (a length-discovery seek, or a pane
            // catching up to an advanced timeline): each probe grows the length
            // by one, so repaint immediately — discovery runs as fast as probes
            // land instead of one per 30 fps decode-poll tick.
            ctx.request_repaint();
        } else if self.export.run.is_some()
            || self.export.cancel
            || self.work.busy()
            || !self.opening.is_empty()
        {
            ctx.request_repaint_after(DECODE_POLL);
        } else if self
            .panes
            .iter()
            .any(|p| p.watch.on || !p.layer_files.is_empty())
        {
            // Nothing else pending, but a pane is watching a file (its media
            // under Auto-reload, or its layers, always): wake up
            // occasionally to stat it (see `poll_watches`). Slow enough to be
            // negligible over VNC.
            ctx.request_repaint_after(WATCH_POLL);
        }
    }
}

// ---- shared free helpers -------------------------------------------------

fn uv() -> Rect {
    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
}

/// The configured proprietary-operator library directory as a path. When the
/// setting is blank the default is a `LIBS` folder next to the cim executable
/// (`<cim location>/LIBS`); only if the executable path can't be resolved do we
/// fall back to `None` (bare-name `LD_LIBRARY_PATH` resolution).
pub(super) fn cpp_lib_dir(config: &Config) -> Option<PathBuf> {
    let dir = config.cpp_lib_dir.trim();
    if !dir.is_empty() {
        return Some(PathBuf::from(dir));
    }
    default_cpp_lib_dir()
}

/// The playback length and end-state for a timeline of `len` frames (`at_end`
/// once its true end is known), held back by the `frontiers` — the discovered
/// lengths of the other on-screen synced sequences still discovering theirs.
///
/// Only a frontier **short of the timeline** holds it: there the other pane
/// would be clamped to its last discovered frame while this one ran on, so
/// playback waits for it (length cut to that frontier, end not yet known).
/// One that already reaches `len` covers every frame the timeline will show,
/// so it can't hold anything back — counting it anyway is what kept a short
/// Control from ever wrapping: playback sat at its last frame, "waiting" for a
/// longer sequence's undiscovered end that the loop never needs.
fn limit_by_frontiers(
    mut len: usize,
    mut at_end: bool,
    frontiers: impl IntoIterator<Item = usize>,
) -> (usize, bool) {
    for n in frontiers {
        if n < len {
            len = n;
            at_end = false;
        }
    }
    (len, at_end)
}

/// Wrap a degree value into the (-180, 180] range used by the rotation control.
fn wrap180(mut d: f32) -> f32 {
    d %= 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    d
}

/// The fonts the UI draws with: egui's defaults plus a small embedded font (a
/// subset of DejaVu Sans: the Braille block and ⚙ U+2699) so glyphs the bundled
/// fonts lack — the ⠿ drag-handle grip, the operator-parameters ⚙ — render
/// instead of showing tofu. Appended as a *fallback*, so the default proportional/monospace faces
/// are still preferred. **Not every symbol is covered** (no `→` in the
/// proportional face, no `✕`, `↺`, `↗`, `🗑`): check before using one (§18,
/// `locale_text_has_glyphs`), or paint the icon.
pub(crate) fn app_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cimicons".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/cimicons.ttf"
        ))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("cimicons".to_owned());
    }
    fonts
}

/// How close (in points) the pointer must be to a tone-curve handle on the
/// Transformations histogram to grab or remove it.
const CURVE_HANDLE_HIT: f32 = 7.0;

/// `<cim executable directory>/LIBS`, used when no library folder is configured.
fn default_cpp_lib_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("LIBS"))
}
/// The view that maps an export cell of exactly `reg`'s pixel size onto the
/// image-space crop `reg` (1:1, centred) — a pane cropped to the region.
fn region_view(reg: Rect) -> ViewTransform {
    ViewTransform {
        zoom: 1.0,
        center: reg.center().to_vec2(),
        needs_fit: false,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        limit_by_frontiers, CachedTex, PaneTex, ShownRate, TexImage, TexKey, TEXTURE_REUSE_AFTER,
    };
    use eframe::egui;

    /// The Hz readout counts playback steps, not commits: 60 commits a second
    /// that each skip to keep 150 fps read as ~150 Hz, and a re-render of the
    /// frame already shown doesn't count at all.
    #[test]
    fn shown_rate_counts_skipped_steps() {
        let mut r = ShownRate::default();
        for k in 0..60 {
            let steps = if k % 2 == 0 { 2 } else { 3 }; // 2.5 per commit on average
            r.note(k, steps, k as f64 / 60.0);
            r.note(k, steps, k as f64 / 60.0 + 0.001); // same frame again
        }
        let hz = r.hz(59.0 / 60.0);
        assert!((145.0..=155.0).contains(&hz), "{hz}");

        let mut plain = ShownRate::default();
        for k in 0..30 {
            plain.note(k, 1, k as f64 / 30.0);
        }
        assert!((plain.hz(29.0 / 30.0) - 30.0).abs() < 0.5);
    }

    /// Every character of the UI text must exist in the app's proportional
    /// face (the one labels and tooltips draw with) — otherwise it shows as a
    /// box or garbage, as `→` once did in the curve tooltip. Fix a failure by
    /// rewording, or by painting the symbol instead.
    #[test]
    fn locale_text_has_glyphs() {
        let ctx = egui::Context::default();
        ctx.set_fonts(super::app_fonts());
        let font = egui::FontId::proportional(14.0);
        let mut missing = Vec::new();
        ctx.run_pass(Default::default(), |ctx| {
            for (lang, text) in [
                ("en", include_str!("../../locales/en.yml")),
                ("fr", include_str!("../../locales/fr.yml")),
            ] {
                for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
                    for ch in line.chars().filter(|c| !c.is_ascii()) {
                        if !ctx.fonts_mut(|f| f.has_glyph(&font, ch)) {
                            missing.push(format!("{lang}: {ch:?} in {line:?}"));
                        }
                    }
                }
            }
        })
        .textures_delta
        .clear();
        assert!(
            missing.is_empty(),
            "glyphs the UI font lacks:\n{}",
            missing.join("\n")
        );
    }

    /// The same for symbols written straight into the source (`"✕"` on a
    /// button, `"⚙"`, `"·"` in a label…): each must exist in the app's fonts —
    /// the proportional face, or the monospace one for text drawn in it. A
    /// literal only ever printed to the terminal may list its symbol in
    /// `TERMINAL_ONLY`.
    #[test]
    fn source_literals_have_glyphs() {
        const TERMINAL_ONLY: &[char] = &[];
        let ctx = egui::Context::default();
        ctx.set_fonts(super::app_fonts());
        let (prop, mono) = (
            egui::FontId::proportional(14.0),
            egui::FontId::monospace(14.0),
        );
        let mut files = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        let mut sources = Vec::new();
        while let Some(p) = files.pop() {
            for e in std::fs::read_dir(&p).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    files.push(path);
                } else if path.extension().is_some_and(|x| x == "rs") {
                    sources.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        let mut missing = Vec::new();
        ctx.run_pass(Default::default(), |ctx| {
            for (path, text) in &sources {
                for (n, line) in text.lines().enumerate() {
                    if line.trim_start().starts_with("//") {
                        continue;
                    }
                    // The text between each pair of quotes (good enough for
                    // this tree: no raw strings with symbols in them).
                    for lit in line.split('"').skip(1).step_by(2) {
                        for ch in lit.chars().filter(|c| !c.is_ascii()) {
                            let has =
                                ctx.fonts_mut(|f| f.has_glyph(&prop, ch) || f.has_glyph(&mono, ch));
                            if !has && !TERMINAL_ONLY.contains(&ch) {
                                missing.push(format!("{}:{}: {ch:?}", path.display(), n + 1));
                            }
                        }
                    }
                }
            }
        })
        .textures_delta
        .clear();
        assert!(
            missing.is_empty(),
            "glyphs the UI fonts lack:\n{}",
            missing.join("\n")
        );
    }

    /// A short, fully-discovered Control beside longer sequences still
    /// discovering their length: they already cover its every frame, so the
    /// timeline keeps its true end and playback can wrap. Only a frontier short
    /// of the timeline holds it back.
    #[test]
    fn only_a_frontier_short_of_the_timeline_holds_playback() {
        // Nothing else discovering: the timeline as is.
        assert_eq!(limit_by_frontiers(50, true, []), (50, true));
        // Longer sequences still discovering (frontiers at 80 and exactly 50)
        // can't hold a 50-frame timeline: it wraps at its known end.
        assert_eq!(limit_by_frontiers(50, true, [80, 50]), (50, true));
        // One behind the timeline holds it at its frontier, end not yet known.
        assert_eq!(limit_by_frontiers(50, true, [80, 30]), (30, false));
        // The slowest frontier wins.
        assert_eq!(limit_by_frontiers(50, true, [40, 30, 45]), (30, false));
        // A Control still discovering its own end stays not-at-end.
        assert_eq!(limit_by_frontiers(50, false, [80]), (50, false));
    }

    /// A pane's staged textures: the commit flips to exactly the wanted one
    /// (never to a frame rendered ahead), a render reuses only a texture
    /// nothing wants — what this update restated *or* what the last one did,
    /// so a frame rendered ahead isn't written over before it is re-wanted —
    /// written into only once it has been off screen long enough, and `trim`
    /// keeps the wanted ones plus the most recently retired spares.
    #[test]
    fn staged_textures_commit_reuse_and_trim_by_identity() {
        let ctx = egui::Context::default();
        let key = |frame| TexKey {
            frame,
            sig: 7,
            step: 1,
        };
        let tex = |frame| {
            let img = egui::ColorImage::filled([2, 2], egui::Color32::BLACK);
            CachedTex {
                image: TexImage::Managed(ctx.load_texture("t", img, Default::default())),
                shown: frame,
                size: [2, 2],
                sig: 7,
                step: 1,
                retired: 0,
            }
        };
        let mut t = PaneTex::default();
        for f in [1, 2, 3] {
            t.put(tex(f));
        }
        // Frame 1 is shown next, 2 and 3 are rendered ahead.
        t.wanting = vec![key(1), key(2), key(3)];
        t.trim();
        t.commit(key(1), 10);
        assert_eq!(t.front.as_ref().map(|f| f.shown), Some(1));
        assert!(t.has(key(2)) && t.has(key(3)));
        assert_eq!(t.ready_ahead(), 2);
        // Early in the next update only frame 2 is restated so far: the spare
        // a render may take is nothing the last update wanted either.
        t.commit(key(2), 11);
        t.wanting = vec![key(2)];
        assert!(t.spare(11).is_none(), "frames 1 and 3 were still wanted");
        t.wanting.extend([key(3), key(4)]);
        t.trim();
        // Frame 1 left the screen at update 11 and isn't wanted — but it is
        // written into again only once the driver can't still be drawing it.
        assert!(t.spare(11 + TEXTURE_REUSE_AFTER - 1).is_none());
        assert_eq!(t.spare(11 + TEXTURE_REUSE_AFTER).map(|s| s.shown), Some(1));
        assert!(t.has(key(3)), "a frame rendered ahead outlives the trim");
        // Never shown, a texture is free to reuse at once.
        t.put(tex(9));
        assert_eq!(t.spare(12).map(|s| s.shown), Some(9));
        // Once nothing is wanted, the spares go down to the most recently
        // retired few — the rotation the next frames are written into.
        for f in 20..26 {
            let mut x = tex(f);
            x.retired = f as u64;
            t.put(x);
        }
        t.trim();
        t.trim();
        let mut kept: Vec<usize> = t.staged.iter().map(|s| s.shown).collect();
        kept.sort_unstable();
        assert_eq!(kept, vec![23, 24, 25]);
        assert_eq!(t.spare(30).map(|s| s.shown), Some(23), "the oldest first");
        assert!(t.front.is_some(), "what is on screen is never dropped");
    }
}
