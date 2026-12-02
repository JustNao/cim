//! Comparison export (MP4 video, a TIFF stack, or a single PNG/JPEG still).
//!
//! The app builds a self-contained [`ExportPlan`] (a snapshot of layout, views,
//! tone/detail settings and media sources), then composites each timeline frame on the CPU.
//! For **video** it pipes raw RGBA to the `ffmpeg` CLI (H.264) on a worker thread
//! (`app/export_ui.rs::run_export`) while the UI keeps interacting; for a **still**
//! it composes one frame and writes it with [`save_image`]. Uncovered pixels
//! (gutters / letterboxing) are composited **transparent**, so a still never bakes
//! in the dark background (MP4 ignores alpha, keeping its `BG`).

use rust_i18n::t;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{Color32, Pos2, Rect, Vec2};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::curve::Curve;
use crate::media::{FrameData, SeqReader, VideoReader};
use crate::settings::ContrastMode;
use crate::tone::{frame_bounds, synced_index};
use crate::view::ViewTransform;

const BG: [u8; 4] = [24, 24, 24, 255];

/// One channel of a composited output pixel: `u8` for MP4, stills and an 8-bit
/// TIFF, `u16` for a high-depth TIFF ([`ExportPlan::compose16`]). The
/// compositor is written once over this, so both depths share every step —
/// sampling, overlay, labels — and differ only in the panes' rendered buffers.
pub trait Channel: Copy + Default + PartialEq + Send + Sync + 'static {
    /// An 8-bit level at this depth (`v × 257` for 16-bit, so 255 is full scale).
    fn from_u8(v: u8) -> Self;
    /// A 16-bit level at this depth.
    fn from_u16(v: u16) -> Self;
    /// Round and clamp a value in this depth's units.
    fn from_f32(v: f32) -> Self;
    fn to_f32(self) -> f32;
}

impl Channel for u8 {
    fn from_u8(v: u8) -> Self {
        v
    }
    fn from_u16(v: u16) -> Self {
        ((v as u32 + 128) / 257) as u8
    }
    fn from_f32(v: f32) -> Self {
        v.round().clamp(0.0, 255.0) as u8
    }
    fn to_f32(self) -> f32 {
        self as f32
    }
}

impl Channel for u16 {
    fn from_u8(v: u8) -> Self {
        v as u16 * 257
    }
    fn from_u16(v: u16) -> Self {
        v
    }
    fn from_f32(v: f32) -> Self {
        v.round().clamp(0.0, 65535.0) as u16
    }
    fn to_f32(self) -> f32 {
        self as f32
    }
}

/// A composited RGBA frame at either depth, as the export worker hands it to a
/// [`FrameSink`].
pub enum Composite {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

/// Output pixels below which a composite stays serial. Far lower than the
/// display render's threshold (`media::render`'s `PAR_MIN_PX`, 1M): a pixel here
/// costs a layout hit-test, a view transform, a rotation and two buffer lookups
/// — orders of magnitude more than that path's single LUT index — so the split
/// pays for itself on a much smaller frame. A thumbnail-sized still stays serial.
const PAR_MIN_PX: usize = 1 << 14;

/// Where a pane's frames come from during export.
pub enum ExportSource {
    Still(Arc<FrameData>),
    Seq {
        path: std::path::PathBuf,
        /// How the pane's sequence enters the file (an offset token, §4), so
        /// the export reads the same frames the pane shows.
        entry: crate::media::TiffEntry,
    },
    /// A numbered still sequence: one file per frame.
    Files {
        paths: Vec<std::path::PathBuf>,
    },
    /// Several multi-page TIFFs concatenated: `map[frame] = (file, page)`.
    Concat {
        files: Vec<std::path::PathBuf>,
        map: Vec<(usize, usize)>,
    },
    /// A video file, decoded by a persistent streaming `VideoReader` (the
    /// export walks the timeline forward, so the sequential path dominates).
    Video {
        path: std::path::PathBuf,
    },
    /// A **binary Compute pane** (`Add`/`Sub`), recomputed per exported frame
    /// from its two inputs — so a Compute pane animates in the video exactly as
    /// it does live, instead of freezing on the result that happened to be on
    /// screen. Each input carries its own timeline mapping and reader, and is an
    /// `ExportSource` in its own right, so Compute panes chained onto Compute
    /// panes nest here too. The per-pixel maths is `media::combine_frames` — the
    /// same function the live pane calls.
    ///
    /// The **reductions** (mean/median/std) never appear here: they reduce whatever
    /// frames are *resident*, which is a property of the live cache, so the plan
    /// snapshots the on-screen result as a `Still` — the only way to replicate
    /// the view exactly.
    Computed {
        kind: crate::media::Reduce,
        a: Box<SourceInput>,
        b: Box<SourceInput>,
    },
    /// A pane under the media manager's **Scale** toggle: `inner`'s frames,
    /// nearest-resampled to `size` (the Control media's) exactly as the live
    /// pane's are (`FrameData::resample_nearest`). A scaled **still** needs no
    /// wrapper — its `Still` snapshot is already the resampled frame.
    Scaled {
        inner: Box<ExportSource>,
        size: [usize; 2],
    },
}

/// One decodable input of a [`ExportSource::Computed`]: a source, the timeline
/// mapping that decides which of its frames is showing at position `t` (the same
/// `count`/`sync_temporal`/`own_frame` triple a pane carries), and its own
/// persistent reader.
pub struct SourceInput {
    source: ExportSource,
    count: usize,
    sync_temporal: bool,
    own_frame: usize,
    reader: Option<ExportReader>,
    cur_file: Option<usize>,
}

impl SourceInput {
    pub fn new(source: ExportSource, count: usize, sync_temporal: bool, own_frame: usize) -> Self {
        Self {
            source,
            count,
            sync_temporal,
            own_frame,
            reader: None,
            cur_file: None,
        }
    }

    /// The frame this input *shows* at timeline position `t` — the export mirror
    /// of the live `frame_disp`, which is what a Compute pane reads.
    fn frame_at(&mut self, t: usize) -> Option<Arc<FrameData>> {
        let idx = synced_index(t, self.count, self.sync_temporal, self.own_frame);
        decode_source(&mut self.source, idx, &mut self.reader, &mut self.cur_file)
    }
}

/// Either persistent reader kind an export pane/overlay can hold.
// As in `decoder::Reader`: one long-lived reader per export pane, so evening out
// the variants would just add an indirection on every decode.
#[allow(clippy::large_enum_variant)]
enum ExportReader {
    Tiff(SeqReader),
    Video(VideoReader),
}

/// One pane, snapshotted for export, plus a small decode/render cache.
pub struct ExportPane {
    pub view: ViewTransform,
    pub contrast: ContrastMode,
    pub details: bool,
    /// The operator tones' construction parameters (the pane's
    /// `ToneOptions::op_params`), so the export builds the same instances.
    pub op_params: crate::op_params::OpParamSel,
    /// The pane's LUT_ALPHA GPU toggle (`ToneOptions::lut_alpha_gpu`), so the
    /// export runs the same build of the operator as the view.
    pub lut_alpha_gpu: bool,
    /// Linear-clip state: `Some(percent)` clips that percentile off each tail,
    /// `None` maps the full range. Snapshotted from the pane's tone (LUT_ALPHA
    /// always `None` — it takes the full range and does its own contrast).
    pub clip: Option<f32>,
    /// Explicit tone curve, overriding `clip` when `Some`. For a "Share clip"
    /// pane (`share_clip`) this is refreshed **per exported frame** by
    /// `ExportPlan::compose` from the Control media's bounds (so an animated
    /// Control is tracked, matching the live view). A pane on a **manual curve**
    /// or **global statistics** — its own, or a Control's it shares — gets that
    /// curve / the live global window here once, fixed for the whole export.
    /// Otherwise `None`.
    pub window: Option<Curve>,
    /// Region (full-image space) this pane's bounds are computed over, or `None`
    /// for the whole frame — snapshotted from `CimApp::tone_region`, so a pane
    /// whose tone is pinned to the stats region exports with the bounds it
    /// displays rather than whole-frame ones.
    pub region: Option<Rect>,
    /// Whether this pane follows the Control media's "Share clip" bounds. When
    /// set, `compose` rewrites `window` from `ExportPlan::control` each frame.
    pub share_clip: bool,
    /// Colormap palette when the pane's tone is `Colormap` (else `None`).
    pub palette: Option<crate::palette::Palette>,
    /// Display rotation in **radians**, about the image centre (0 = none). Applied
    /// when sampling so an exported pane matches the rotated live view.
    pub rotation: f32,
    /// Per-source-frame rotation added to `rotation`, in radians — the DAI
    /// camera rotation (`CimApp::dai_rotation_track`), which varies along a
    /// sequence. Empty = none; a frame past its end adds nothing.
    pub dai_rotation: Vec<f32>,
    pub count: usize,
    pub sync_temporal: bool,
    pub own_frame: usize,
    pub source: ExportSource,

    /// Persistent reader for `Seq`/`Concat`/`Video` sources, opened on first
    /// use, so a long export doesn't re-walk the IFD chain (or re-seek the
    /// video stream) for every frame.
    reader: Option<ExportReader>,
    /// Which concatenated file `reader` is currently open on (reopened when the
    /// timeline crosses into the next file).
    cur_file: Option<usize>,
    /// The freshly decoded source frame, stashed between the decode phase and the
    /// render phase (the render needs the crop box, computed from every pane's
    /// size after all have decoded). `raw_idx` = which frame it holds.
    raw_frame: Option<Arc<FrameData>>,
    raw_idx: Option<usize>,
    /// The frame index currently *rendered* into `cur_display`, plus the crop box
    /// it was rendered at — so an unchanged (frame, box) skips re-rendering.
    cur_idx: Option<usize>,
    cur_box: Option<[usize; 4]>,
    /// The rendered display RGBA — **only the cropped region** (`cur_render_size`),
    /// whose top-left is `cur_origin` in full-image pixels.
    cur_display: Option<Vec<u8>>,
    /// The 16-bit counterpart of `cur_display` (RGB, three samples per pixel),
    /// rendered instead of it while `wide` is set.
    cur_wide: Option<Vec<u16>>,
    /// Render at 16-bit (`render_display16`) for a high-depth export
    /// ([`ExportPlan::set_wide`]).
    wide: bool,
    cur_origin: [usize; 2],
    cur_render_size: [usize; 2],
    /// Full source-frame size (kept for the rotation centre and overlay mapping,
    /// which work in full-image space regardless of the crop).
    cur_size: [usize; 2],
    /// This pane's proprietary operator instances, reused across the exported
    /// frames (rebuilt only on a size change) — same lifecycle as the live view.
    ops: crate::imageproc::PaneOps,
    /// Cached value→display table, reused across this pane's exported frames.
    lut: crate::media::ToneLut,
    /// Optional boolean-mask overlay tinted over this pane (mirrors the live view).
    overlay: Option<ExportOverlay>,
}

/// A boolean-mask overlay snapshotted for export: its own source + decode cache,
/// plus the tint. Sampled in the pane's image space and blended over the base.
struct ExportOverlay {
    source: ExportSource,
    count: usize,
    sync_temporal: bool,
    own_frame: usize,
    color: [u8; 3],
    alpha: u8,
    reader: Option<ExportReader>,
    cur_file: Option<usize>,
    cur_idx: Option<usize>,
    /// Rendered overlay RGBA (true → colour at `alpha`, false → transparent).
    cur_mask: Option<Vec<u8>>,
    cur_size: [usize; 2],
}

impl ExportOverlay {
    fn src_index(&self, t: usize) -> usize {
        synced_index(t, self.count, self.sync_temporal, self.own_frame)
    }
}

/// Decode frame `idx` from `source`, keeping `reader`/`cur_file` warm for
/// seekable sources. `None` means "keep the previous frame" (open/decode miss).
///
/// `&mut source` because a [`ExportSource::Computed`] drives its own inputs'
/// readers; every other variant only reads it.
fn decode_source(
    source: &mut ExportSource,
    idx: usize,
    reader: &mut Option<ExportReader>,
    cur_file: &mut Option<usize>,
) -> Option<Arc<FrameData>> {
    // The warm reader is always the kind its source opened (one source per
    // pane/overlay), so a mismatch can't happen; `None` = decode miss.
    let tiff_decode = |reader: &mut Option<ExportReader>, page: usize| match reader {
        Some(ExportReader::Tiff(r)) => match r.decode(page) {
            Ok(Some(f)) => Some(Arc::new(f)),
            _ => None,
        },
        _ => None,
    };
    match source {
        ExportSource::Still(f) => Some(f.clone()),
        ExportSource::Seq { path, entry } => {
            if reader.is_none() {
                let pages = Arc::default();
                *reader = Some(ExportReader::Tiff(
                    SeqReader::open_entry(path, pages, *entry).ok()?,
                ));
            }
            tiff_decode(reader, idx)
        }
        ExportSource::Files { paths } => crate::media::decode_file(paths.get(idx)?)
            .ok()
            .map(Arc::new),
        ExportSource::Concat { files, map } => {
            let &(file, page) = map.get(idx)?;
            if *cur_file != Some(file) {
                *reader = Some(ExportReader::Tiff(SeqReader::open(files.get(file)?).ok()?));
                *cur_file = Some(file);
            }
            tiff_decode(reader, page)
        }
        ExportSource::Video { path } => {
            if reader.is_none() {
                *reader = Some(ExportReader::Video(VideoReader::open(path).ok()?));
            }
            match reader {
                Some(ExportReader::Video(r)) => r.decode(idx).ok().flatten(),
                _ => None,
            }
        }
        // `idx` is the timeline position here (a Compute pane is set up to pass
        // `t` straight through); each input maps it to its own frame.
        ExportSource::Computed { kind, a, b } => {
            let (fa, fb) = (a.frame_at(idx)?, b.frame_at(idx)?);
            crate::media::combine_frames(&fa, &fb, *kind).map(Arc::new)
        }
        ExportSource::Scaled { inner, size } => {
            let f = decode_source(inner, idx, reader, cur_file)?;
            Some(if f.size == *size {
                f
            } else {
                Arc::new(f.resample_nearest(*size))
            })
        }
    }
}

/// The Control media, snapshotted so the export can recompute the shared "Share
/// clip" window **per exported frame** (mirroring the live `control_clip_bounds`,
/// which re-derives the Control's bounds every frame). Holds its own persistent
/// decoder plus the tone parameters needed to reproduce `own_tone_bounds`.
pub(crate) struct ControlBounds {
    source: ExportSource,
    count: usize,
    sync_temporal: bool,
    own_frame: usize,
    /// `Some(pct)` clips that percentile off each tail; `None` maps the full
    /// range (also when the Control is LUT_ALPHA — full range, own contrast).
    clip: Option<f32>,
    /// Region (image space) the Control's bounds are computed over — the export
    /// crop or its stats region — or `None` for the whole frame.
    region: Option<Rect>,
    reader: Option<ExportReader>,
    cur_file: Option<usize>,
    /// The last computed `(idx, bounds)` so an unchanged source frame is reused.
    cur_idx: Option<usize>,
    cur_bounds: Option<(f32, f32)>,
}

impl ControlBounds {
    /// The Control's display bounds `[lo, hi]` for timeline position `t`,
    /// recomputed only when its source frame changes; `None` if it can't be
    /// decoded (the Share-clip panes then fall back to their own `clip`).
    fn bounds_at(&mut self, t: usize) -> Option<(f32, f32)> {
        let idx = synced_index(t, self.count, self.sync_temporal, self.own_frame);
        if self.cur_idx == Some(idx) {
            return self.cur_bounds;
        }
        let frame = decode_source(&mut self.source, idx, &mut self.reader, &mut self.cur_file)?;
        let b = frame_bounds(&frame, self.clip, self.region);
        self.cur_idx = Some(idx);
        self.cur_bounds = Some(b);
        Some(b)
    }
}

impl ExportPane {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        view: ViewTransform,
        contrast: ContrastMode,
        details: bool,
        clip: Option<f32>,
        count: usize,
        sync_temporal: bool,
        own_frame: usize,
        source: ExportSource,
    ) -> Self {
        Self {
            view,
            contrast,
            details,
            op_params: Default::default(),
            lut_alpha_gpu: true,
            clip,
            window: None,
            region: None,
            share_clip: false,
            palette: None,
            rotation: 0.0,
            dai_rotation: Vec::new(),
            count,
            sync_temporal,
            own_frame,
            source,
            reader: None,
            cur_file: None,
            raw_frame: None,
            raw_idx: None,
            cur_idx: None,
            cur_box: None,
            cur_display: None,
            cur_wide: None,
            wide: false,
            cur_origin: [0, 0],
            cur_render_size: [0, 0],
            cur_size: [0, 0],
            ops: crate::imageproc::PaneOps::default(),
            lut: crate::media::ToneLut::default(),
            overlay: None,
        }
    }

    /// Attach a boolean-mask overlay tinted `color` at `alpha`, sourced from the
    /// mask media `source` (with its own timeline sync like a pane).
    #[allow(clippy::too_many_arguments)]
    pub fn set_overlay(
        &mut self,
        source: ExportSource,
        count: usize,
        sync_temporal: bool,
        own_frame: usize,
        color: [u8; 3],
        alpha: u8,
    ) {
        self.overlay = Some(ExportOverlay {
            source,
            count,
            sync_temporal,
            own_frame,
            color,
            alpha,
            reader: None,
            cur_file: None,
            cur_idx: None,
            cur_mask: None,
            cur_size: [0, 0],
        });
    }

    /// Which source frame this pane shows at timeline position `t`.
    fn src_index(&self, t: usize) -> usize {
        synced_index(t, self.count, self.sync_temporal, self.own_frame)
    }

    /// Decode + render the mask overlay for timeline `t` (if any), caching the
    /// tinted RGBA to blend during sampling.
    fn ensure_overlay(&mut self, t: usize) {
        let Some(ov) = &mut self.overlay else {
            return;
        };
        let idx = ov.src_index(t);
        if ov.cur_idx == Some(idx) {
            return;
        }
        if let Some(frame) = decode_source(&mut ov.source, idx, &mut ov.reader, &mut ov.cur_file) {
            ov.cur_size = frame.size;
            let mut buf = ov.cur_mask.take().unwrap_or_default();
            // Match the live view: a boolean mask tints where true, any other
            // single-channel image tints by normalised intensity, and a colour
            // image draws its own colours with pure black keyed out.
            if frame.color_channels() == 3 {
                frame.render_color_rgba(ov.alpha, &mut buf);
            } else if frame.is_mask() {
                frame.render_mask_rgba(ov.color, ov.alpha, &mut buf);
            } else {
                frame.render_intensity_rgba(ov.color, ov.alpha, &mut buf);
            }
            ov.cur_mask = Some(buf);
            ov.cur_idx = Some(idx);
        }
    }

    /// Phase 1 — decode the source frame for timeline `t` (and its overlay) and
    /// stash it for the render phase. The render can't run yet: the crop box is
    /// computed once *all* panes' sizes are known (`ExportPlan::pane_boxes`). A
    /// no-op when the same frame is already decoded; keeps the previous on a miss.
    fn decode(&mut self, t: usize) {
        self.ensure_overlay(t);
        let idx = self.src_index(t);
        if self.raw_idx == Some(idx) {
            return;
        }
        let Some(frame) =
            decode_source(&mut self.source, idx, &mut self.reader, &mut self.cur_file)
        else {
            return;
        };
        self.cur_size = frame.size;
        self.raw_frame = Some(frame);
        self.raw_idx = Some(idx);
    }

    /// Phase 2 — render the pane's display buffer for the source-space crop box
    /// `b = [x0, y0, w, h]`, running the **whole** tone pipeline (LUT bounds, LUT
    /// render, and the proprietary LUT_ALPHA / details operators) on **only that
    /// sub-rectangle**, so a small crop never processes the full image. `None` =
    /// the pane isn't sampled by the output (nothing to render).
    ///
    /// The box is the axis-aligned bounding box, in the *unrotated* source image,
    /// of the pixels the (possibly rotated) crop actually samples — so a rotated
    /// pane renders the tight source rectangle that covers its rotated region.
    fn render(&mut self, b: Option<[usize; 4]>) {
        if self.cur_idx == self.raw_idx && self.cur_box == b {
            return; // already rendered this frame at this box
        }
        let Some(frame) = self.raw_frame.clone() else {
            return;
        };
        let Some([x0, y0, cw, ch]) = b else {
            self.cur_display = None;
            self.cur_wide = None;
            self.cur_box = None;
            self.cur_idx = self.raw_idx;
            return;
        };
        // The tone is the pane's, never the crop's: the view computes bounds and
        // runs the operators on the whole frame, so an export showing part of
        // the image (zoomed in, or an export crop) must too, or its contrast
        // drifts from what was on screen. Bounds come from `frame_bounds` on the
        // full frame (memoized there, so no cost), restricted only by a region
        // the view also uses (`tone_region`). The Linear clip toggle + its
        // per-tail percentile (`self.clip`) mirror the pane's tone; LUT_ALPHA
        // takes the full range (`clip == None`).
        //
        // A plain render is a per-pixel map, so it only renders the sampled box.
        // An operator's output depends on its whole input (LUT_ALPHA's
        // auto-contrast over it), so it renders the whole frame — exactly the
        // classic (non-adaptive) view; adaptive regions are view-dependent by
        // design and are not reproduced.
        let ops = crate::imageproc::Ops::for_tone(
            self.contrast,
            self.details,
            self.op_params,
            self.lut_alpha_gpu,
        );
        let [fw, fh] = frame.size;
        let [x0, y0, cw, ch] = if crate::imageproc::ops_active(&frame, ops) {
            [0, 0, fw, fh]
        } else {
            [x0, y0, cw, ch]
        };
        // Skip the copy when the box already covers the whole frame (e.g. a
        // full-view export), so that common case is no slower than before.
        let cropped;
        let sub: &FrameData = if x0 == 0 && y0 == 0 && cw == fw && ch == fh {
            &frame
        } else {
            cropped = frame.crop(x0, y0, cw, ch);
            &cropped
        };
        // Explicit bounds (from "Share clip" — the Control media's [lo, hi])
        // override everything else, exactly as `tone_bounds` does live.
        let curve = match self.window {
            Some(win) => win,
            None => {
                let (lo, hi) = frame_bounds(&frame, self.clip, self.region);
                Curve::linear(lo, hi)
            }
        };
        // Export always renders at full resolution — the adaptive display's
        // decimated regions never apply here.
        let whole = crate::media::Region::whole(sub.size, 1);
        // The one shared render tail (Colormap palette, plain LUT, or operators
        // on a full-precision 16-bit render) — identical to the live view by
        // construction, which is the whole point of it being one function.
        // Same mono-only Colormap gate as the live view, so a multi-channel or
        // mask frame falls back to the plain render on both sides.
        let display = crate::imageproc::Display {
            curve,
            palette: self
                .palette
                .filter(|_| crate::tone::uses_colormap(self.contrast, sub)),
            ops,
        };
        if self.wide {
            let mut rgb = self.cur_wide.take().unwrap_or_default();
            self.ops
                .render_display16(sub, display, whole, &mut self.lut, &mut rgb);
            self.cur_wide = Some(rgb);
            self.cur_display = None;
        } else {
            let mut rgba = self.cur_display.take().unwrap_or_default();
            self.ops
                .render_display(sub, display, whole, &mut self.lut, &mut rgba);
            self.cur_display = Some(rgba);
            self.cur_wide = None;
        }
        self.cur_origin = [x0, y0];
        self.cur_render_size = [cw, ch];
        self.cur_box = b;
        self.cur_idx = self.raw_idx;
    }

    /// Borrow the read-only slice of this pane the compositor samples through.
    /// Cheap (a few copies plus two slice borrows), so it can be taken per call.
    fn sampler(&self) -> PaneSampler<'_> {
        let rotation = self.rotation
            + self
                .raw_idx
                .and_then(|i| self.dai_rotation.get(i))
                .copied()
                .unwrap_or(0.0);
        PaneSampler {
            view: self.view,
            unrotation: (rotation != 0.0).then(|| (-rotation).sin_cos()),
            cur_display: self.cur_display.as_deref(),
            cur_wide: self.cur_wide.as_deref(),
            cur_origin: self.cur_origin,
            cur_render_size: self.cur_render_size,
            cur_size: self.cur_size,
            overlay: self.overlay.as_ref().and_then(|ov| {
                Some(MaskSampler {
                    buf: ov.cur_mask.as_deref()?,
                    size: ov.cur_size,
                })
            }),
        }
    }
}

/// The read-only view of an [`ExportPane`] that sampling needs: the rendered
/// display buffer plus the geometry mapping a composition point onto it.
///
/// This exists so the composite loop can run **across cores**. `ExportPane` is
/// not `Sync` — it owns its proprietary operator instances
/// (`imageproc::Instance` is `Send` but deliberately not `Sync`, one thread per
/// pane) and its persistent reader — so rayon can't share a `&ExportPane`. None
/// of that is touched once the render phase has finished; borrowing only the
/// plain-data fields is what lets the pixels split.
struct PaneSampler<'a> {
    view: ViewTransform,
    /// `sin_cos` of the inverse display rotation, `None` when unrotated —
    /// taken once here rather than for every output pixel.
    unrotation: Option<(f32, f32)>,
    cur_display: Option<&'a [u8]>,
    cur_wide: Option<&'a [u16]>,
    cur_origin: [usize; 2],
    cur_render_size: [usize; 2],
    cur_size: [usize; 2],
    overlay: Option<MaskSampler<'a>>,
}

/// The rendered mask overlay of a pane, as sampled over the base image.
struct MaskSampler<'a> {
    buf: &'a [u8],
    size: [usize; 2],
}

impl PaneSampler<'_> {
    /// Undo the pane's display rotation on a sampled image point: map the point
    /// `ip` (in the unrotated view's image space) to the source pixel it shows by
    /// rotating it by `-rotation` about the image centre. Mirrors the live view's
    /// `rot_screen_to_img`.
    fn unrotate(&self, ip: Vec2) -> Vec2 {
        let Some((s, c)) = self.unrotation else {
            return ip;
        };
        let [w, h] = self.cur_size;
        let center = Vec2::new(w as f32 / 2.0, h as f32 / 2.0);
        let d = ip - center;
        center + Vec2::new(d.x * c - d.y * s, d.x * s + d.y * c)
    }

    /// Sample the composited pane colour (base image with the mask overlay, if
    /// any, blended on top) at image-space point `ip`.
    fn sample<P: Channel>(&self, ip: Vec2) -> Option<[P; 3]> {
        let base = self.sample_base(ip)?;
        Some(self.blend_overlay(base, ip))
    }

    /// Blend the mask overlay over `base` at image point `ip`. The overlay shares
    /// the base image's rect 1:1 in image space, so `ip` indexes both.
    ///
    /// A **mismatched** overlay is skipped, not stretched — matching the live view
    /// (`CimApp::prepare_overlay`, which returns `None` rather than draw one). A
    /// newly selected mismatched source is rejected up front with an error popup,
    /// so this only guards later per-frame size drift within a sequence; stretching
    /// it here would put an overlay in the video that the panes never showed.
    fn blend_overlay<P: Channel>(&self, base: [P; 3], ip: Vec2) -> [P; 3] {
        let Some(ov) = &self.overlay else {
            return base;
        };
        let buf = ov.buf;
        let ([mw, mh], [bw, bh]) = (ov.size, self.cur_size);
        if mw == 0 || mh == 0 || bw == 0 || bh == 0 || [mw, mh] != [bw, bh] {
            return base;
        }
        let (mx, my) = (ip.x as usize, ip.y as usize);
        if mx >= mw || my >= mh {
            return base;
        }
        let i = (my * mw + mx) * 4;
        let a = buf[i + 3] as f32 / 255.0;
        if a <= 0.0 {
            return base;
        }
        let mut out = base;
        for k in 0..3 {
            out[k] =
                P::from_f32(base[k].to_f32() * (1.0 - a) + P::from_u8(buf[i + k]).to_f32() * a);
        }
        out
    }

    /// Nearest-neighbour sample of the base image at image point `ip`. Always
    /// nearest so every exported pixel is a true source value, never a blend —
    /// upscaling just replicates source pixels.
    fn sample_base<P: Channel>(&self, ip: Vec2) -> Option<[P; 3]> {
        // `cur_display` covers only the crop box (`cur_render_size`) whose top-left
        // is `cur_origin` in full-image pixels — shift `ip` into that sub-buffer.
        let [ox, oy] = self.cur_origin;
        let [cw, ch] = self.cur_render_size;
        let x = ip.x - ox as f32;
        let y = ip.y - oy as f32;
        if cw == 0 || ch == 0 || x < 0.0 || y < 0.0 || x >= cw as f32 || y >= ch as f32 {
            return None;
        }
        let px = y as usize * cw + x as usize;
        if let Some(buf) = self.cur_wide {
            let i = px * 3;
            return Some([buf[i], buf[i + 1], buf[i + 2]].map(P::from_u16));
        }
        let buf = self.cur_display?;
        let i = px * 4;
        Some([buf[i], buf[i + 1], buf[i + 2]].map(P::from_u8))
    }
}

/// Where a media's name label sits inside its cell of the output.
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LabelAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    MidLeft,
    Center,
    MidRight,
    BottomLeft,
    #[default]
    BottomCenter,
    BottomRight,
}

impl LabelAnchor {
    /// The 3×3 grid, row-major (top → bottom, left → right) — the order the
    /// panel's selector draws.
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::MidLeft,
        Self::Center,
        Self::MidRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    /// The command-line name (`--label-anchor`), one per [`Self::ALL`] entry.
    pub fn token(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopCenter => "top",
            Self::TopRight => "top-right",
            Self::MidLeft => "left",
            Self::Center => "center",
            Self::MidRight => "right",
            Self::BottomLeft => "bottom-left",
            Self::BottomCenter => "bottom",
            Self::BottomRight => "bottom-right",
        }
    }

    /// Inverse of [`Self::token`] (case-insensitive).
    pub fn from_token(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|a| a.token() == s)
    }

    /// Horizontal / vertical placement fractions (0 = min edge, 1 = max edge),
    /// applied to the free space left over after the label and its margin.
    pub fn fractions(self) -> (f32, f32) {
        let x = match self {
            Self::TopLeft | Self::MidLeft | Self::BottomLeft => 0.0,
            Self::TopCenter | Self::Center | Self::BottomCenter => 0.5,
            Self::TopRight | Self::MidRight | Self::BottomRight => 1.0,
        };
        let y = match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => 0.0,
            Self::MidLeft | Self::Center | Self::MidRight => 0.5,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => 1.0,
        };
        (x, y)
    }
}

/// How every exported media name is drawn (one global style for all labels).
/// Sizes are in **output pixels**, so a label is the same size whatever the
/// zoom or the composition scale.
///
/// Persisted in the config (`settings::ExportSettings`); colours are stored as
/// their premultiplied `[r, g, b, a]` bytes.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LabelStyle {
    pub size_px: f32,
    #[serde(with = "rgba")]
    pub color: Color32,
    pub background: bool,
    #[serde(with = "rgba")]
    pub bg_color: Color32,
    pub anchor: LabelAnchor,
    /// Gap between the label (or its background box) and the cell edge.
    pub margin: f32,
}

impl LabelStyle {
    /// Text sizes outside this range are refused: the label is rasterized
    /// through egui's font atlas, and an absurd size would blow it up.
    pub const MIN_SIZE: f32 = 8.0;
    pub const MAX_SIZE: f32 = 200.0;

    /// Padding around the text inside the background box.
    pub fn bg_pad(&self) -> f32 {
        (self.size_px * 0.35).round()
    }
}

/// Serde for a `Color32` as its premultiplied `[r, g, b, a]` bytes (egui's own
/// serde support is behind a feature this crate doesn't enable).
mod rgba {
    use eframe::egui::Color32;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(c: &Color32, s: S) -> Result<S::Ok, S::Error> {
        c.to_array().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Color32, D::Error> {
        let [r, g, b, a] = <[u8; 4]>::deserialize(d)?;
        Ok(Color32::from_rgba_premultiplied(r, g, b, a))
    }
}

impl Default for LabelStyle {
    fn default() -> Self {
        Self {
            size_px: 40.0,
            color: Color32::WHITE,
            background: false,
            bg_color: Color32::from_black_alpha(153),
            anchor: LabelAnchor::default(),
            margin: 8.0,
        }
    }
}

/// One label rasterized to a coverage bitmap (the text's antialiased alpha),
/// built once per export from egui's font atlas so the exported text matches the
/// UI font exactly — and so no egui font type has to cross to the worker thread.
pub struct LabelBitmap {
    pub w: usize,
    pub h: usize,
    /// `w * h` coverage values, row-major.
    pub alpha: Vec<u8>,
}

/// One cell of a grid export. `place` is the slot in composition space; `area`
/// is the screen rect the pane's `view` was calibrated to; `content` is the
/// sub-rect of `area` that `place` shows. Decoupling `place` from `area` lets the
/// export pack each pane's *content* flush (no gaps or background margins)
/// regardless of how it was panned/zoomed on screen: a composition point in
/// `place` is remapped into `content` (same size) before the view samples it.
pub struct GridCell {
    pub pane: usize,
    pub place: Rect,
    pub area: Rect,
    pub content: Rect,
}

/// Which pane occupies which region of the composited frame.
pub enum ExportLayout {
    Grid(Vec<GridCell>),
    Single(usize, Rect), // pane, image area
    Ab {
        // wipe
        a: usize,
        b: usize,
        img: Rect,
        split_x: f32,
    },
}

/// A resolved hit: which pane, the screen area its view maps against, and the
/// point (in that area's space) to sample.
struct Located {
    pane: usize,
    area: Rect,
    sample: Pos2,
}

impl ExportLayout {
    fn locate(&self, c: Pos2) -> Option<Located> {
        match self {
            ExportLayout::Grid(cells) => {
                cells.iter().find(|g| g.place.contains(c)).map(|g| Located {
                    pane: g.pane,
                    area: g.area,
                    sample: g.content.min + (c - g.place.min),
                })
            }
            ExportLayout::Single(i, r) => r.contains(c).then_some(Located {
                pane: *i,
                area: *r,
                sample: c,
            }),
            ExportLayout::Ab { a, b, img, split_x } => img.contains(c).then_some(Located {
                pane: if c.x < *split_x { *a } else { *b },
                area: *img,
                sample: c,
            }),
        }
    }
}

pub struct ExportPlan {
    pub panes: Vec<ExportPane>,
    pub layout: ExportLayout,
    /// The Control media, present only when some pane has "Share clip" on — used
    /// to recompute the shared window per exported frame. `None` otherwise.
    pub(crate) control: Option<ControlBounds>,
    pub region: Rect,
    /// Per-pane name label (same order as `panes`; `None` = no label for that
    /// pane, e.g. the whole feature is off). Rasterized once at plan time.
    pub labels: Vec<Option<LabelBitmap>>,
    pub label_style: LabelStyle,
    pub out_w: usize,
    pub out_h: usize,
    /// First timeline frame to export; frame `t` of the output shows timeline
    /// position `start + t`.
    pub start: usize,
    pub total: usize,
}

impl ExportPlan {
    /// Attach the Control media so `compose` recomputes the shared "Share clip"
    /// window from its frame each exported frame. Call once, only when some pane
    /// has share_clip on; `clip`/`region` snapshot the Control's own tone.
    #[allow(clippy::too_many_arguments)]
    pub fn set_share_clip_control(
        &mut self,
        source: ExportSource,
        count: usize,
        sync_temporal: bool,
        own_frame: usize,
        clip: Option<f32>,
        region: Option<Rect>,
    ) {
        self.control = Some(ControlBounds {
            source,
            count,
            sync_temporal,
            own_frame,
            clip,
            region,
            reader: None,
            cur_file: None,
            cur_idx: None,
            cur_bounds: None,
        });
    }

    /// Composite output frame `t` (of `total`) into an RGBA buffer.
    pub fn compose(&mut self, t: usize) -> Vec<u8> {
        self.compose_px(t)
    }

    /// [`compose`](Self::compose) at 16 bits per channel, for a high-depth TIFF
    /// — after [`set_wide`](Self::set_wide), or the panes are still 8-bit.
    pub fn compose16(&mut self, t: usize) -> Vec<u16> {
        self.compose_px(t)
    }

    /// Render the panes at 16-bit (`true`) or 8-bit. Set before composing.
    pub fn set_wide(&mut self, wide: bool) {
        for p in &mut self.panes {
            if p.wide != wide {
                p.wide = wide;
                p.cur_idx = None; // re-render at the new depth
            }
        }
    }

    fn compose_px<P: Channel>(&mut self, t: usize) -> Vec<P> {
        // Decode every pane's source frame first (so their sizes are known), then
        // compute the source-space crop box each one actually needs and render
        // only that sub-rectangle — the tone pipeline (LUT + operators) never
        // touches pixels outside the exported region.
        //
        // Panes are fully independent here (each owns its reader, operator
        // instances and caches), so with several panes both phases run them on
        // **scoped threads in parallel** — a grid export is paced by its slowest
        // pane, not the sum of all panes. The box computation between the phases
        // needs every pane's decoded size, hence two joins. A single pane skips
        // the spawn overhead and runs inline.
        let start = self.start;
        // "Share clip" panes lock to the Control media's bounds. Recompute those
        // bounds from the Control's frame for THIS timeline position (as the live
        // view does every frame), then push the one shared window onto every
        // share_clip pane so they stay identical. `None` (Control undecodable)
        // leaves each pane to fall back to its own `clip`.
        if let Some(ctrl) = self.control.as_mut() {
            let win = ctrl.bounds_at(start + t);
            for p in &mut self.panes {
                if p.share_clip {
                    p.window = win.map(|(lo, hi)| Curve::linear(lo, hi));
                }
            }
        }
        if self.panes.len() == 1 {
            self.panes[0].decode(start + t);
        } else {
            thread::scope(|s| {
                for p in &mut self.panes {
                    s.spawn(move || p.decode(start + t));
                }
            });
        }
        let boxes = self.pane_boxes();
        if self.panes.len() == 1 {
            self.panes[0].render(boxes[0]);
        } else {
            thread::scope(|s| {
                for (p, b) in self.panes.iter_mut().zip(boxes) {
                    s.spawn(move || p.render(b));
                }
            });
        }
        let (w, h) = (self.out_w, self.out_h);
        let (rw, rh) = (self.region.width(), self.region.height());
        let mut out = vec![P::default(); w * h * 4];
        // The panes are fully rendered by now, so the resample below only *reads*
        // them — every output pixel is an independent function of that read-only
        // state. Rows are therefore disjoint and the buffer splits by row.
        let (samplers, layout, region) = (
            self.panes
                .iter()
                .map(ExportPane::sampler)
                .collect::<Vec<_>>(),
            &self.layout,
            self.region,
        );
        let bg = [BG[0], BG[1], BG[2]].map(P::from_u8);
        let row = |oy: usize, dst: &mut [P]| {
            let cy = region.min.y + (oy as f32 + 0.5) / h as f32 * rh;
            for ox in 0..w {
                let cx = region.min.x + (ox as f32 + 0.5) / w as f32 * rw;
                let c = Pos2::new(cx, cy);
                // Uncovered pixels (gutters between panes, letterboxing around an
                // image) get alpha 0 — flagged as background. The still export
                // crops them off (`crop_to_content`); MP4 (yuv420p) ignores alpha,
                // so its dark `BG` is unchanged.
                let mut col = [bg[0], bg[1], bg[2], P::default()];
                if let Some(loc) = layout.locate(c) {
                    let pane = &samplers[loc.pane];
                    let ip = pane.unrotate(pane.view.screen_to_img(loc.sample, loc.area));
                    if let Some(rgb) = pane.sample::<P>(ip) {
                        col = [rgb[0], rgb[1], rgb[2], P::from_u8(255)];
                    }
                }
                dst[ox * 4..ox * 4 + 4].copy_from_slice(&col);
            }
        };
        if w * h >= PAR_MIN_PX {
            out.par_chunks_mut(w * 4)
                .enumerate()
                .for_each(|(oy, dst)| row(oy, dst));
        } else {
            for (oy, dst) in out.chunks_mut(w * 4).enumerate() {
                row(oy, dst);
            }
        }
        // Names are burned in **after** the resample, in output pixels: the text
        // is then crisp and exactly `size_px` tall whatever the zoom or output
        // height — and every layout / both formats get it, since the still path
        // composes through here too.
        self.draw_labels(&mut out);
        out
    }

    /// The composition-space rect each pane's label is placed in: its grid slot,
    /// the single image area, or its half of the A/B wipe. `None` when the pane
    /// isn't in the exported region at all.
    fn label_rects(&self) -> Vec<Option<Rect>> {
        // Indexed by label, which is index-aligned with `panes` by construction.
        let mut rects: Vec<Option<Rect>> = vec![None; self.labels.len()];
        let mut put = |pane: usize, r: Rect| {
            let Some(slot) = rects.get_mut(pane) else {
                return;
            };
            let r = self.region.intersect(r);
            if r.width() > 0.0 && r.height() > 0.0 {
                *slot = Some(r);
            }
        };
        match &self.layout {
            ExportLayout::Grid(cells) => {
                for g in cells {
                    put(g.pane, g.place);
                }
            }
            ExportLayout::Single(i, r) => put(*i, *r),
            ExportLayout::Ab { a, b, img, split_x } => {
                let mid = split_x.clamp(img.min.x, img.max.x);
                put(*a, Rect::from_min_max(img.min, Pos2::new(mid, img.max.y)));
                put(*b, Rect::from_min_max(Pos2::new(mid, img.min.y), img.max));
            }
        }
        rects
    }

    /// Blend every pane's name label into the composited output buffer (RGBA,
    /// `out_w × out_h`). Labelled pixels are forced opaque so a still's
    /// `crop_to_content` keeps them and never trims a label off.
    fn draw_labels<P: Channel>(&self, out: &mut [P]) {
        if self.labels.iter().all(|l| l.is_none()) {
            return;
        }
        let st = &self.label_style;
        let (w, h) = (self.out_w, self.out_h);
        let (rw, rh) = (
            self.region.width().max(1e-6),
            self.region.height().max(1e-6),
        );
        let to_out = |p: Pos2| {
            Pos2::new(
                (p.x - self.region.min.x) / rw * w as f32,
                (p.y - self.region.min.y) / rh * h as f32,
            )
        };
        for (cell, label) in self.label_rects().into_iter().zip(&self.labels) {
            let (Some(cell), Some(lb)) = (cell, label.as_ref()) else {
                continue;
            };
            if lb.w == 0 || lb.h == 0 {
                continue;
            }
            let cell = Rect::from_min_max(to_out(cell.min), to_out(cell.max));
            // The box the label occupies (text plus its background padding); the
            // anchor distributes whatever space is left after the margin.
            let pad = if st.background { st.bg_pad() } else { 0.0 };
            let (bw, bh) = (lb.w as f32 + 2.0 * pad, lb.h as f32 + 2.0 * pad);
            let (fx, fy) = st.anchor.fractions();
            let free_x = (cell.width() - bw - 2.0 * st.margin).max(0.0);
            let free_y = (cell.height() - bh - 2.0 * st.margin).max(0.0);
            let bx = cell.min.x + st.margin + free_x * fx;
            let by = cell.min.y + st.margin + free_y * fy;

            if st.background && st.bg_color != Color32::TRANSPARENT {
                blend_rect(
                    out,
                    w,
                    h,
                    Rect::from_min_size(Pos2::new(bx, by), Vec2::new(bw, bh)),
                    |dst| blend_px(dst, st.bg_color, 1.0),
                );
            }
            // The glyph coverage, tinted with the text colour.
            let (tx, ty) = ((bx + pad).round() as i64, (by + pad).round() as i64);
            for gy in 0..lb.h {
                let oy = ty + gy as i64;
                if oy < 0 || oy >= h as i64 {
                    continue;
                }
                for gx in 0..lb.w {
                    let ox = tx + gx as i64;
                    if ox < 0 || ox >= w as i64 {
                        continue;
                    }
                    let cov = lb.alpha[gy * lb.w + gx] as f32 / 255.0;
                    if cov <= 0.0 {
                        continue;
                    }
                    let o = (oy as usize * w + ox as usize) * 4;
                    blend_px(&mut out[o..o + 4], st.color, cov);
                }
            }
        }
    }

    /// Per-pane source-image crop box `[x0, y0, w, h]` (or `None` when a pane is
    /// not sampled): the axis-aligned bounding box, in the *unrotated* source
    /// image, of the pixels the exported region actually reads from that pane.
    ///
    /// The composition→source map (region → cell content → view `screen_to_img` →
    /// `unrotate`) is a pure affine (the view is a rotation-free similarity, and
    /// `unrotate` is a rotation), so an axis-aligned composition rectangle maps to
    /// a parallelogram whose bounding box is exactly the bound over its four
    /// corners — mapping corners is exact for any rotation, and O(cells) rather
    /// than a per-output-pixel pass. A 1px pad absorbs rounding at the edges.
    fn pane_boxes(&self) -> Vec<Option<[usize; 4]>> {
        // Accumulate a float bbox (min/max source x,y) per pane over mapped corners.
        let mut acc: Vec<Option<(f32, f32, f32, f32)>> = vec![None; self.panes.len()];
        let hit = |acc: &mut Vec<Option<(f32, f32, f32, f32)>>,
                   pane: usize,
                   sample: Pos2,
                   area: Rect| {
            let p = self.panes[pane].sampler();
            let ip = p.unrotate(p.view.screen_to_img(sample, area));
            let e = &mut acc[pane];
            *e = Some(match *e {
                None => (ip.x, ip.y, ip.x, ip.y),
                Some((x0, y0, x1, y1)) => (x0.min(ip.x), y0.min(ip.y), x1.max(ip.x), y1.max(ip.y)),
            });
        };
        let corners = |r: Rect| {
            [
                r.min,
                Pos2::new(r.max.x, r.min.y),
                Pos2::new(r.min.x, r.max.y),
                r.max,
            ]
        };
        // A rectangle with real area (intersect can yield an empty/negative one).
        let positive = |r: Rect| r.width() > 0.0 && r.height() > 0.0;
        match &self.layout {
            ExportLayout::Single(i, r) => {
                let cr = self.region.intersect(*r);
                if positive(cr) {
                    for c in corners(cr) {
                        hit(&mut acc, *i, c, *r);
                    }
                }
            }
            ExportLayout::Ab { a, b, img, split_x } => {
                let base = self.region.intersect(*img);
                if positive(base) {
                    let mid = split_x.clamp(base.min.x, base.max.x);
                    let left = Rect::from_min_max(base.min, Pos2::new(mid, base.max.y));
                    let right = Rect::from_min_max(Pos2::new(mid, base.min.y), base.max);
                    if positive(left) {
                        for c in corners(left) {
                            hit(&mut acc, *a, c, *img);
                        }
                    }
                    if positive(right) {
                        for c in corners(right) {
                            hit(&mut acc, *b, c, *img);
                        }
                    }
                }
            }
            ExportLayout::Grid(cells) => {
                for g in cells {
                    let pr = self.region.intersect(g.place);
                    if !positive(pr) {
                        continue;
                    }
                    // A composition point maps into `content` before the view samples.
                    let off = g.content.min - g.place.min;
                    for c in corners(pr) {
                        hit(&mut acc, g.pane, c + off, g.area);
                    }
                }
            }
        }
        // Float bbox → integer pixel box, padded then clamped to each frame's size.
        acc.into_iter()
            .enumerate()
            .map(|(i, e)| {
                let (x0, y0, x1, y1) = e?;
                let [w, h] = self.panes[i].cur_size;
                if w == 0 || h == 0 {
                    return None;
                }
                let clampw = |v: f32| v.max(0.0).min(w as f32) as usize;
                let clamph = |v: f32| v.max(0.0).min(h as f32) as usize;
                let ix0 = clampw((x0 - 1.0).floor());
                let iy0 = clamph((y0 - 1.0).floor());
                let ix1 = clampw((x1 + 1.0).floor() + 1.0);
                let iy1 = clamph((y1 + 1.0).floor() + 1.0);
                (ix1 > ix0 && iy1 > iy0).then_some([ix0, iy0, ix1 - ix0, iy1 - iy0])
            })
            .collect()
    }
}

/// Blend the label colour `col` at coverage `cov` over one RGBA pixel, forcing
/// it opaque: a label pixel is content, so a still's `crop_to_content` must keep
/// it even when it falls on the transparent background.
///
/// This is the blend the label preview gets from egui's painter, so the two
/// match: a `Color32` is **premultiplied** (in linear space, which is how the
/// colour picker stores it), and egui composites it in gamma space as
/// `dst·(1 − a·cov) + c·cov`. Unmultiplying it and applying the alpha here
/// instead lands somewhere else — a translucent coloured background came out
/// visibly fainter in the export than in the preview.
fn blend_px<P: Channel>(dst: &mut [P], col: Color32, cov: f32) {
    // An uncovered (alpha-0) pixel holds the background colour but isn't really
    // there — blend against `BG` explicitly, so a label hanging over the gutter
    // fades into the same dark background the video shows.
    let base = if dst[3] == P::default() {
        [BG[0], BG[1], BG[2]].map(P::from_u8)
    } else {
        [dst[0], dst[1], dst[2]]
    };
    let keep = 1.0 - col.a() as f32 / 255.0 * cov;
    let col = col.to_array();
    for k in 0..3 {
        dst[k] = P::from_f32(base[k].to_f32() * keep + P::from_u8(col[k]).to_f32() * cov);
    }
    dst[3] = P::from_u8(255);
}

/// Apply `f` to every output pixel inside `r` (clipped to the `w × h` buffer).
fn blend_rect<P>(out: &mut [P], w: usize, h: usize, r: Rect, f: impl Fn(&mut [P])) {
    let x0 = (r.min.x.round() as i64).clamp(0, w as i64) as usize;
    let y0 = (r.min.y.round() as i64).clamp(0, h as i64) as usize;
    let x1 = (r.max.x.round() as i64).clamp(0, w as i64) as usize;
    let y1 = (r.max.y.round() as i64).clamp(0, h as i64) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let o = (y * w + x) * 4;
            f(&mut out[o..o + 4]);
        }
    }
}

/// Where the export worker (`run_export`) writes each composited RGBA frame, in
/// timeline order: the ffmpeg [`Encoder`] or a [`TiffWriter`].
pub trait FrameSink: Send {
    fn write_frame(&mut self, frame: &Composite) -> Result<(), String>;
    /// Finalise the output after the last frame.
    fn finish(&mut self) -> Result<(), String>;
    /// Abandon the output (cancel / error).
    fn kill(&mut self);
}

/// A running ffmpeg encoder fed raw RGBA frames over stdin.
pub struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    log: Arc<Mutex<String>>,
}

impl Encoder {
    pub fn start(path: &Path, w: usize, h: usize, fps: f32, crf: u32) -> Result<Self, String> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
        ])
        .arg(format!("{w}x{h}"))
        .arg("-framerate")
        .arg(format!("{fps}"))
        .args([
            "-i", "pipe:0", "-an", "-c:v", "libx264", "-preset", "medium",
        ])
        .args(["-pix_fmt", "yuv420p", "-crf"])
        .arg(format!("{crf}"))
        .args(["-movflags", "+faststart"])
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "ffmpeg not found on PATH. Install it (RHEL: `sudo dnf install ffmpeg`, \
                 Ubuntu: `sudo apt install ffmpeg`, Windows: ffmpeg.org) and retry."
                    .to_string()
            } else {
                format!("failed to start ffmpeg: {e}")
            }
        })?;

        let stdin = child.stdin.take();
        let log = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let l = log.clone();
            thread::spawn(move || {
                let mut s = String::new();
                let _ = err.read_to_string(&mut s);
                *l.lock().unwrap() = s; // drained so ffmpeg never blocks on stderr
            });
        }
        Ok(Self { child, stdin, log })
    }
}

impl FrameSink for Encoder {
    fn write_frame(&mut self, frame: &Composite) -> Result<(), String> {
        // Video is always composed at 8 bits.
        let Composite::U8(buf) = frame else {
            return Err("ffmpeg takes 8-bit frames".into());
        };
        self.stdin
            .as_mut()
            .ok_or_else(|| "encoder stdin closed".to_string())?
            .write_all(buf)
            .map_err(|e| format!("write to ffmpeg: {e}"))
    }

    fn finish(&mut self) -> Result<(), String> {
        self.stdin.take(); // closing stdin lets ffmpeg finalise the file
        let status = self.child.wait().map_err(|e| format!("wait ffmpeg: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            let tail = self.log.lock().unwrap();
            let tail: String = tail.lines().rev().take(3).collect::<Vec<_>>().join(" | ");
            Err(t!("error.ffmpeg_failed", err = tail).into_owned())
        }
    }

    fn kill(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A TIFF being written one page per exported frame — a one-frame range is a
/// plain single image, a longer one a multi-page stack. 8-bit, like every
/// other format: the export is the view, not the source samples. LZW, and
/// BigTIFF once the raw pixels could pass the classic format's 4 GiB offsets.
pub struct TiffWriter {
    enc: Option<TiffOut>,
    path: PathBuf,
    w: usize,
    h: usize,
    /// A single page is a still: crop it to the content like a PNG
    /// ([`crop_to_content`]). A stack keeps the full size, so every page has
    /// the same shape.
    single: bool,
}

enum TiffOut {
    Classic(tiff::encoder::TiffEncoder<BufWriter<File>>),
    Big(tiff::encoder::TiffEncoder<BufWriter<File>, tiff::encoder::TiffKindBig>),
}

impl TiffWriter {
    /// Start a `frames`-page TIFF of `w`×`h` composited frames at `path`.
    pub fn start(path: &Path, w: usize, h: usize, frames: usize) -> Result<Self, String> {
        use tiff::encoder::{Compression, TiffEncoder};
        let err = |e: tiff::TiffError| format!("write TIFF: {e}");
        let file = BufWriter::new(
            File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?,
        );
        // Raw RGB size: compression only shrinks it, so this never picks the
        // classic format for a file that could outgrow it.
        // Sized for 16-bit samples, the larger of the two depths.
        let big = (w * h * 6) as u64 * frames as u64 > (u32::MAX as u64) / 2;
        let enc = if big {
            TiffOut::Big(
                TiffEncoder::new_big(file)
                    .map_err(err)?
                    .with_compression(Compression::Lzw),
            )
        } else {
            TiffOut::Classic(
                TiffEncoder::new(file)
                    .map_err(err)?
                    .with_compression(Compression::Lzw),
            )
        };
        Ok(Self {
            enc: Some(enc),
            path: path.to_owned(),
            w,
            h,
            single: frames == 1,
        })
    }
}

/// Write one composited RGBA frame as a TIFF page: **single-channel** (`H×W`,
/// so a stack reads back as `N×H×W`) when every pixel is grey — a mono media
/// renders R = G = B, and the background is grey too — else RGB. Decided per
/// page, so a colour overlay or label on one frame can't turn the whole stack
/// to RGB; alpha is dropped (the background keeps its colour, as in MP4).
fn write_tiff_page<K, G, C>(
    enc: &mut tiff::encoder::TiffEncoder<BufWriter<File>, K>,
    w: usize,
    h: usize,
    rgba: &[G::Inner],
) -> Result<(), String>
where
    K: tiff::encoder::TiffKind,
    G: tiff::encoder::colortype::ColorType,
    C: tiff::encoder::colortype::ColorType<Inner = G::Inner>,
    G::Inner: Copy + PartialEq,
    [G::Inner]: tiff::encoder::TiffValue,
{
    let px = || rgba.as_chunks::<4>().0.iter();
    let res = if px().all(|p| p[0] == p[1] && p[1] == p[2]) {
        let grey: Vec<G::Inner> = px().map(|p| p[0]).collect();
        enc.write_image::<G>(w as u32, h as u32, &grey)
    } else {
        let rgb: Vec<G::Inner> = px().flat_map(|p| [p[0], p[1], p[2]]).collect();
        enc.write_image::<C>(w as u32, h as u32, &rgb)
    };
    res.map_err(|e| format!("write TIFF: {e}"))
}

impl TiffWriter {
    /// Write one page at the composite's own depth: `G` (grey) / `C` (RGB).
    fn page<P: Channel, G, C>(&mut self, buf: &[P]) -> Result<(), String>
    where
        G: tiff::encoder::colortype::ColorType<Inner = P>,
        C: tiff::encoder::colortype::ColorType<Inner = P>,
        [P]: tiff::encoder::TiffValue,
    {
        let cropped = self
            .single
            .then(|| crop_to_content(buf, self.w, self.h))
            .flatten();
        let (w, h, rgba) = match &cropped {
            Some((cw, ch, v)) => (*cw, *ch, v.as_slice()),
            None => (self.w, self.h, buf),
        };
        match self.enc.as_mut().ok_or("TIFF already closed")? {
            TiffOut::Classic(e) => write_tiff_page::<_, G, C>(e, w, h, rgba),
            TiffOut::Big(e) => write_tiff_page::<_, G, C>(e, w, h, rgba),
        }
    }
}

impl FrameSink for TiffWriter {
    fn write_frame(&mut self, frame: &Composite) -> Result<(), String> {
        use tiff::encoder::colortype::{Gray16, Gray8, RGB16, RGB8};
        match frame {
            Composite::U8(buf) => self.page::<u8, Gray8, RGB8>(buf),
            Composite::U16(buf) => self.page::<u16, Gray16, RGB16>(buf),
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        // Each page is complete once written; dropping flushes the buffer.
        self.enc.take();
        Ok(())
    }

    fn kill(&mut self) {
        self.enc.take();
        let _ = std::fs::remove_file(&self.path); // a partial stack is no use
    }
}

/// Crop an RGBA buffer to the bounding box of its **content** (pixels with
/// alpha > 0), discarding the surrounding background so a still export cuts the
/// gutters/letterboxing off entirely. Returns `None` when everything is
/// background. Interior background (e.g. a grid gutter) can't be removed from a
/// rectangle, so those pixels keep alpha 0.
pub fn crop_to_content<P: Channel>(
    rgba: &[P],
    w: usize,
    h: usize,
) -> Option<(usize, usize, Vec<P>)> {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            if rgba[(y * w + x) * 4 + 3] != P::default() {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x > max_x {
        return None; // no content
    }
    let (cw, ch) = (max_x - min_x + 1, max_y - min_y + 1);
    let mut out = vec![P::default(); cw * ch * 4];
    for y in 0..ch {
        let src = ((min_y + y) * w + min_x) * 4;
        let dst = y * cw * 4;
        out[dst..dst + cw * 4].copy_from_slice(&rgba[src..src + cw * 4]);
    }
    Some((cw, ch, out))
}

/// Save one composited RGBA frame as a still image, format chosen by extension.
/// The background is already cropped off by [`crop_to_content`]; any residual
/// (interior) transparent pixels are kept as-is for PNG, and flattened onto white
/// for JPEG (which has no alpha) so a black background is never baked in.
pub fn save_image(path: &Path, w: usize, h: usize, rgba: &[u8]) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => image::save_buffer(path, rgba, w as u32, h as u32, image::ColorType::Rgba8)
            .map_err(|e| format!("write PNG: {e}")),
        "jpg" | "jpeg" => {
            let mut rgb = vec![0u8; w * h * 3];
            for i in 0..w * h {
                if rgba[i * 4 + 3] == 0 {
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&[255, 255, 255]);
                } else {
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&rgba[i * 4..i * 4 + 3]);
                }
            }
            image::save_buffer(path, &rgb, w as u32, h as u32, image::ColorType::Rgb8)
                .map_err(|e| format!("write JPEG: {e}"))
        }
        other => Err(t!("error.save_extension", ext = other, exts = ".png, .jpg").into_owned()),
    }
}

/// Output pixel size for a region and target height (both forced even).
pub fn out_dims(region: Rect, target_h: u32) -> (usize, usize) {
    let h = (target_h.max(2) as usize) & !1;
    let aspect = (region.width() / region.height().max(1.0)).max(0.01);
    let w = (((h as f32 * aspect).round() as usize).max(2)) & !1;
    (w, h)
}

#[cfg(test)]
mod tests {
    /// A translucent label colour blends like egui's painter blends it in the
    /// preview (premultiplied `dst·(1−a) + c`), not with its alpha applied twice.
    #[test]
    fn label_colour_blends_like_the_preview() {
        use super::*;
        // As the colour picker stores a half-transparent white: premultiplied
        // in linear space, so its channels sit well above 128.
        let c = Color32::from_rgba_unmultiplied(255, 255, 255, 128);
        let mut px = [100u8, 100, 100, 255];
        blend_px(&mut px, c, 1.0);
        let preview = (100.0 * (1.0 - c.a() as f32 / 255.0) + c.r() as f32).round() as u8;
        assert!(px[0].abs_diff(preview) <= 1, "{} vs {}", px[0], preview);
    }

    use super::*;
    use crate::media::Samples;

    /// A label lands in the corner its anchor names, in **output** pixels, and
    /// paints opaque (so a still's `crop_to_content` keeps it). Uses a synthetic
    /// bitmap, so no egui font atlas is needed.
    #[test]
    fn label_lands_at_its_anchor() {
        let (w, h) = (40usize, 20usize);
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32));
        let bitmap = || LabelBitmap {
            w: 3,
            h: 3,
            alpha: vec![255; 9],
        };
        // Top-left vs bottom-right of the same cell, no background box and no
        // margin, so the label sits exactly in the corner.
        let corner = |anchor: LabelAnchor| {
            let plan = ExportPlan {
                panes: Vec::new(),
                layout: ExportLayout::Single(0, cell),
                control: None,
                region: cell,
                labels: vec![Some(bitmap())],
                label_style: LabelStyle {
                    background: false,
                    margin: 0.0,
                    color: Color32::WHITE,
                    anchor,
                    ..LabelStyle::default()
                },
                out_w: w,
                out_h: h,
                start: 0,
                total: 1,
            };
            let mut out = vec![0u8; w * h * 4];
            plan.draw_labels(&mut out);
            // Bounding box of the opaque (labelled) pixels.
            let mut bb: Option<(usize, usize, usize, usize)> = None;
            for y in 0..h {
                for x in 0..w {
                    if out[(y * w + x) * 4 + 3] == 255 {
                        bb = Some(match bb {
                            None => (x, y, x, y),
                            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                        });
                    }
                }
            }
            bb.expect("label drew nothing")
        };
        assert_eq!(corner(LabelAnchor::TopLeft), (0, 0, 2, 2));
        assert_eq!(
            corner(LabelAnchor::BottomRight),
            (w - 3, h - 3, w - 1, h - 1)
        );
    }

    /// The `labels` vector is index-aligned with `panes`, so a labelled A/B
    /// export puts each name on its own side of the wipe.
    #[test]
    fn ab_labels_land_on_their_own_side() {
        let (w, h) = (40usize, 20usize);
        let img = Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32));
        let plan = ExportPlan {
            panes: Vec::new(),
            layout: ExportLayout::Ab {
                a: 0,
                b: 1,
                img,
                split_x: w as f32 / 2.0,
            },
            control: None,
            region: img,
            labels: (0..2)
                .map(|_| {
                    Some(LabelBitmap {
                        w: 3,
                        h: 3,
                        alpha: vec![255; 9],
                    })
                })
                .collect(),
            label_style: LabelStyle {
                background: false,
                margin: 0.0,
                anchor: LabelAnchor::TopLeft,
                ..LabelStyle::default()
            },
            out_w: w,
            out_h: h,
            start: 0,
            total: 1,
        };
        let mut out = vec![0u8; w * h * 4];
        plan.draw_labels(&mut out);
        // A's label at the left edge, B's at the split — one per side.
        assert_eq!(out[3], 255, "A label missing at the left edge");
        assert_eq!(out[(w / 2) * 4 + 3], 255, "B label missing at the split");
    }

    /// In a **multi-row** grid each label is anchored inside its own cell, which
    /// is a *fraction* of the output rather than the whole frame. This is the
    /// fact the export panel's label preview scales by (`preview_geom` and its
    /// `scale`): a preview measuring against the full output height instead
    /// undersizes the text — and its margins — by the row count.
    #[test]
    fn grid_labels_are_anchored_inside_their_own_cell() {
        let (w, h) = (40usize, 20usize);
        let region = Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32));
        // 2×2 packed grid of 20×10 cells over a 40×20 output (1:1).
        let cells: Vec<GridCell> = (0..4)
            .map(|k| {
                let place = Rect::from_min_size(
                    Pos2::new((k % 2) as f32 * 20.0, (k / 2) as f32 * 10.0),
                    Vec2::new(20.0, 10.0),
                );
                GridCell {
                    pane: k,
                    place,
                    area: place,
                    content: place,
                }
            })
            .collect();
        let plan = ExportPlan {
            panes: Vec::new(),
            layout: ExportLayout::Grid(cells),
            control: None,
            region,
            labels: (0..4)
                .map(|_| {
                    Some(LabelBitmap {
                        w: 3,
                        h: 3,
                        alpha: vec![255; 9],
                    })
                })
                .collect(),
            label_style: LabelStyle {
                background: false,
                margin: 0.0,
                color: Color32::WHITE,
                anchor: LabelAnchor::TopLeft,
                ..LabelStyle::default()
            },
            out_w: w,
            out_h: h,
            start: 0,
            total: 1,
        };
        let mut out = vec![0u8; w * h * 4];
        plan.draw_labels(&mut out);
        // Every cell's own top-left corner is labelled — four labels, four cells.
        for (k, (x, y)) in [(0, 0), (20, 0), (0, 10), (20, 10)].into_iter().enumerate() {
            assert_eq!(
                out[(y * w + x) * 4 + 3],
                255,
                "cell {k} not labelled at its own top-left"
            );
        }
    }

    /// An image-space crop exported 1:1 must reproduce exactly the region's
    /// pixels: cell of the crop's size + view (zoom 1, centred on the crop).
    #[test]
    fn region_crop_is_pixel_exact() {
        // 8×8 gradient: value = y*8 + x, easy to identify per pixel.
        let frame = FrameData::new([8, 8], 1, Samples::U8((0..64).collect()));
        // Crop the 4×2 region at (2, 3).
        let reg = Rect::from_min_size(Pos2::new(2.0, 3.0), Vec2::new(4.0, 2.0));
        let cell = Rect::from_min_size(Pos2::ZERO, reg.size());
        let view = ViewTransform {
            zoom: 1.0,
            center: reg.center().to_vec2(),
            needs_fit: false,
        };
        let pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no clip
            1,
            true,
            0,
            ExportSource::Still(Arc::new(frame)),
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 4,
            out_h: 2,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for oy in 0..2 {
            for ox in 0..4 {
                let expect = (3 + oy) * 8 + (2 + ox); // source pixel value
                let got = buf[(oy * 4 + ox) * 4] as usize;
                assert_eq!(got, expect, "pixel ({ox},{oy})");
            }
        }
    }

    /// A **rotated** pane with a small region crop still exports pixel-exact: the
    /// render box is the source bounding box of the rotated crop, and sampling
    /// offsets into that sub-buffer. 180° flips the region about the image centre.
    #[test]
    fn rotated_region_crop_is_pixel_exact() {
        let frame = FrameData::new([8, 8], 1, Samples::U8((0..64).collect()));
        let reg = Rect::from_min_size(Pos2::new(2.0, 3.0), Vec2::new(4.0, 2.0));
        let cell = Rect::from_min_size(Pos2::ZERO, reg.size());
        let view = ViewTransform {
            zoom: 1.0,
            center: reg.center().to_vec2(),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None,
            1,
            true,
            0,
            ExportSource::Still(Arc::new(frame)),
        );
        pane.rotation = std::f32::consts::PI; // 180°
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 4,
            out_h: 2,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for oy in 0..2usize {
            for ox in 0..4usize {
                // 180° about the 8×8 centre maps the unrotated crop pixel
                // (2+ox, 3+oy) to (5-ox, 4-oy).
                let expect = (4 - oy) * 8 + (5 - ox);
                let got = buf[(oy * 4 + ox) * 4] as usize;
                assert_eq!(got, expect, "pixel ({ox},{oy})");
            }
        }
    }

    /// Two panes decode + render on scoped threads (the parallel compose path):
    /// a side-by-side grid of two stills must land each pane's pixels in its own
    /// half, exactly as the sequential path did.
    #[test]
    fn two_pane_grid_composes_in_parallel() {
        let a = FrameData::new([4, 4], 1, Samples::U8(vec![50; 16]));
        let b = FrameData::new([4, 4], 1, Samples::U8(vec![200; 16]));
        let cell = |x0: f32| Rect::from_min_size(Pos2::new(x0, 0.0), Vec2::new(4.0, 4.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(2.0, 2.0),
            needs_fit: false,
        };
        let mk = |f: FrameData| {
            ExportPane::new(
                view,
                ContrastMode::Linear,
                false,
                None, // no clip
                1,
                true,
                0,
                ExportSource::Still(Arc::new(f)),
            )
        };
        let cells = vec![
            GridCell {
                pane: 0,
                place: cell(0.0),
                area: cell(0.0),
                content: cell(0.0),
            },
            GridCell {
                pane: 1,
                place: cell(4.0),
                area: cell(4.0),
                content: cell(4.0),
            },
        ];
        let mut plan = ExportPlan {
            panes: vec![mk(a), mk(b)],
            layout: ExportLayout::Grid(cells),
            control: None,
            region: Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 4.0)),
            out_w: 8,
            out_h: 4,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for y in 0..4usize {
            for x in 0..8usize {
                let v = buf[(y * 8 + x) * 4];
                assert_eq!(v, if x < 4 { 50 } else { 200 }, "pixel ({x},{y})");
            }
        }
    }

    /// A mask overlay must tint the exported composite: diagonal mask pixels
    /// take the overlay colour, the rest keep the base image.
    #[test]
    fn mask_overlay_tints_export() {
        let base = FrameData::new([8, 8], 1, Samples::U8(vec![100u8; 64]));
        let mut m = vec![0u8; 64];
        for k in 0..8 {
            m[k * 8 + k] = 1; // true on the diagonal
        }
        let mask = FrameData::new_mask([8, 8], 1, Samples::U8(m));

        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(4.0, 4.0),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no clip
            1,
            true,
            0,
            ExportSource::Still(Arc::new(base)),
        );
        pane.set_overlay(
            ExportSource::Still(Arc::new(mask)),
            1,
            true,
            0,
            [255, 0, 0],
            255,
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 8,
            out_h: 8,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for y in 0..8 {
            for x in 0..8 {
                let o = (y * 8 + x) * 4;
                let px = [buf[o], buf[o + 1], buf[o + 2]];
                if x == y {
                    assert_eq!(px, [255, 0, 0], "diagonal ({x},{y}) tinted");
                } else {
                    assert_eq!(px, [100, 100, 100], "off-diagonal ({x},{y}) base");
                }
            }
        }
    }

    /// A mask overlay whose frame size differs from the base is **skipped**, not
    /// stretched — matching `CimApp::prepare_overlay`, which returns `None`. The
    /// export used to rescale it, so a sequence whose page sizes drift showed no
    /// overlay on screen and a stretched one in the video (agents.md §10).
    #[test]
    fn a_mismatched_overlay_is_skipped_not_stretched() {
        let base = FrameData::new([8, 8], 1, Samples::U8(vec![100u8; 64]));
        // Half-size mask, entirely true: stretching it would tint every pixel.
        let mask = FrameData::new_mask([4, 4], 1, Samples::U8(vec![1u8; 16]));

        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(4.0, 4.0),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None,
            1,
            true,
            0,
            ExportSource::Still(Arc::new(base)),
        );
        pane.set_overlay(
            ExportSource::Still(Arc::new(mask)),
            1,
            true,
            0,
            [255, 0, 0],
            255,
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 8,
            out_h: 8,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for y in 0..8 {
            for x in 0..8 {
                let o = (y * 8 + x) * 4;
                assert_eq!(
                    [buf[o], buf[o + 1], buf[o + 2]],
                    [100, 100, 100],
                    "({x},{y}) must keep the base colour, untinted"
                );
            }
        }
    }

    /// A pane whose tone is pinned to a region exports with **that region's**
    /// bounds, not whole-frame ones — the export mirror of `own_tone_bounds`
    /// taking `tone_region` into account. Before `ExportPane::region` existed the
    /// export had no region at all, so a region-pinned pane exported with a
    /// visibly different contrast than it displayed.
    #[test]
    fn a_pinned_region_drives_the_exported_tone() {
        // Left half spans 0..=3; the right half holds a single bright outlier, so
        // whole-frame bounds (0..200) and left-half bounds (0..3) differ sharply.
        let mut v = vec![0u8; 64];
        for y in 0..8 {
            for x in 0..4 {
                v[y * 8 + x] = x as u8;
            }
        }
        v[8 * 4 + 4] = 200;
        let frame = Arc::new(FrameData::new([8, 8], 1, Samples::U8(v)));

        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(4.0, 4.0),
            needs_fit: false,
        };
        let compose_with = |region: Option<Rect>| {
            let mut pane = ExportPane::new(
                view,
                ContrastMode::Linear,
                false,
                None, // clip off: bounds are the region's plain extent
                1,
                true,
                0,
                ExportSource::Still(frame.clone()),
            );
            pane.region = region;
            let mut plan = ExportPlan {
                panes: vec![pane],
                layout: ExportLayout::Single(0, cell),
                control: None,
                region: cell,
                out_w: 8,
                out_h: 8,
                labels: Vec::new(),
                label_style: LabelStyle::default(),
                start: 0,
                total: 1,
            };
            plan.compose(0)
        };

        let region = Rect::from_min_max(Pos2::ZERO, Pos2::new(4.0, 8.0));
        let pinned = compose_with(Some(region));
        let whole = compose_with(None);

        // The bounds the live view would use for the same region, applied by hand.
        let (lo, hi) = frame.region_display_bounds(0, 0, 4, 8, false, 0.01);
        let expect = |val: u8| (((val as f32 - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0) as u8;

        for y in 0..8 {
            for x in 0..4 {
                let o = (y * 8 + x) * 4;
                assert_eq!(
                    pinned[o],
                    expect(x as u8),
                    "({x},{y}) must use the region's bounds"
                );
            }
        }
        // And it genuinely differs from the whole-frame tone, so the assertion
        // above is not vacuous.
        assert_ne!(
            pinned, whole,
            "a pinned region must change the exported tone"
        );
    }

    /// A 180° pane rotation flips the exported image about its centre: output
    /// pixel (x, y) shows source pixel (w-1-x, h-1-y).
    #[test]
    fn rotation_180_flips_export() {
        let frame = FrameData::new([8, 8], 1, Samples::U8((0..64).collect()));
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(4.0, 4.0),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no clip
            1,
            true,
            0,
            ExportSource::Still(Arc::new(frame)),
        );
        pane.rotation = std::f32::consts::PI; // 180°
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 8,
            out_h: 8,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for oy in 0..8usize {
            for ox in 0..8usize {
                let expect = (7 - oy) * 8 + (7 - ox); // flipped source value
                let got = buf[(oy * 8 + ox) * 4] as usize;
                assert_eq!(got, expect, "pixel ({ox},{oy})");
            }
        }
    }

    /// The DAI rotation is per source frame and adds to the pane's own: a
    /// sequence whose second page records 180° exports that page flipped and the
    /// first one untouched, and a pane rotation of 180° on top cancels it.
    #[test]
    fn dai_rotation_follows_the_exported_frame() {
        let dir = crate::testutil::fixture_dir("export_dai_rot");
        let paths = crate::testutil::write_png_run(&dir, 2, 8, 8);
        let src = |k: usize, x: usize, y: usize| {
            ((y * 8 + x) as u8)
                .wrapping_mul(31)
                .wrapping_add(k as u8 * 10) as usize
        };
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(4.0, 4.0),
            needs_fit: false,
        };
        let compose = |base: f32| {
            let mut pane = ExportPane::new(
                view,
                ContrastMode::Linear,
                false,
                None,
                2,
                true,
                0,
                ExportSource::Files {
                    paths: paths.clone(),
                },
            );
            pane.rotation = base;
            pane.dai_rotation = vec![0.0, std::f32::consts::PI];
            let mut plan = ExportPlan {
                panes: vec![pane],
                layout: ExportLayout::Single(0, cell),
                control: None,
                region: cell,
                out_w: 8,
                out_h: 8,
                labels: Vec::new(),
                label_style: LabelStyle::default(),
                start: 0,
                total: 2,
            };
            (plan.compose(0), plan.compose(1))
        };
        let at = |buf: &[u8], x: usize, y: usize| buf[(y * 8 + x) * 4] as usize;
        let (f0, f1) = compose(0.0);
        assert_eq!(at(&f0, 1, 2), src(0, 1, 2));
        assert_eq!(at(&f1, 1, 2), src(1, 6, 5));
        let (f0, f1) = compose(std::f32::consts::PI);
        assert_eq!(at(&f0, 1, 2), src(0, 6, 5));
        assert_eq!(at(&f1, 1, 2), src(1, 1, 2));
    }

    /// With the image panned so it only partly covers the view, exporting the
    /// **content** region (not the full view) yields no background pixels.
    #[test]
    fn content_region_excludes_background() {
        let frame = FrameData::new([4, 4], 1, Samples::U8((0..16).collect()));
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(10.0, 10.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(2.0, 2.0),
            needs_fit: false,
        };
        // The image occupies only a 4×4 sub-rect of the 10×10 view.
        let content = view.image_rect([4, 4], area).intersect(area);
        let pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no clip
            1,
            true,
            0,
            ExportSource::Still(Arc::new(frame)),
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, area),
            control: None,
            region: content,
            out_w: 4,
            out_h: 4,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);
        for i in 0..4 * 4 {
            assert_eq!(
                buf[i * 4 + 3],
                255,
                "pixel {i} must be content, not background"
            );
        }
    }

    /// The background (alpha 0) is cropped off, leaving only the content's
    /// bounding box.
    /// A TIFF export writes one page per frame: a grey frame as a single
    /// channel (`H×W`, so a stack reads as `N×H×W`), a coloured one as RGB. A
    /// one-frame export is a single page cropped to its content, like a still.
    #[test]
    fn tiff_pages_are_single_channel_when_grey() {
        use tiff::decoder::{Decoder, DecodingResult};
        use tiff::ColorType;
        let (w, h) = (4usize, 2usize);
        let grey: Vec<u8> = (0..w * h)
            .flat_map(|i| [i as u8 * 10; 3].into_iter().chain([255]))
            .collect();
        let mut colour = grey.clone();
        colour[0] = 200; // one red-tinted pixel

        let path = std::env::temp_dir().join("cim_tiff_stack_test.tif");
        let mut out = TiffWriter::start(&path, w, h, 2).expect("start");
        out.write_frame(&Composite::U8(grey.clone()))
            .expect("page 0");
        out.write_frame(&Composite::U8(colour)).expect("page 1");
        out.finish().expect("finish");
        let mut dec = Decoder::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (w as u32, h as u32));
        assert_eq!(dec.colortype().unwrap(), ColorType::Gray(8));
        let DecodingResult::U8(px) = dec.read_image().unwrap() else {
            panic!("8-bit")
        };
        assert_eq!(px, (0..w * h).map(|i| i as u8 * 10).collect::<Vec<_>>());
        assert!(dec.more_images());
        dec.next_image().unwrap();
        assert_eq!(dec.colortype().unwrap(), ColorType::RGB(8));
        let DecodingResult::U8(px) = dec.read_image().unwrap() else {
            panic!("8-bit")
        };
        assert_eq!(&px[..3], &[200, 0, 0]);
        assert!(!dec.more_images());

        // One frame: a single page, cropped to the content.
        let mut one = [BG[0], BG[1], BG[2], 0].repeat(w * h);
        one[4..8].copy_from_slice(&[7, 7, 7, 255]); // pixel (1, 0)
        let mut out = TiffWriter::start(&path, w, h, 1).expect("start");
        out.write_frame(&Composite::U8(one)).expect("page");
        out.finish().expect("finish");
        let mut dec = Decoder::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (1, 1));
        assert_eq!(dec.colortype().unwrap(), ColorType::Gray(8));
        assert!(!dec.more_images());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn crop_to_content_trims_background() {
        // 4×3 buffer, a single opaque pixel at (2,1) surrounded by background.
        let (w, h) = (4usize, 3usize);
        let mut rgba = [BG[0], BG[1], BG[2], 0].repeat(w * h);
        let (px, py) = (2usize, 1usize);
        let i = (py * w + px) * 4;
        rgba[i..i + 4].copy_from_slice(&[10, 20, 30, 255]);
        let (cw, ch, out) = crop_to_content(&rgba, w, h).expect("has content");
        assert_eq!((cw, ch), (1, 1));
        assert_eq!(&out[..4], &[10, 20, 30, 255]);
        // An all-background buffer yields nothing to export.
        assert!(crop_to_content(&vec![0u8; w * h * 4], w, h).is_none());
    }

    /// A full-frame 1:1 export must equal the live LUT render byte-for-byte,
    /// including the pane's clip percentile (the export honours the same tone
    /// as the view). This locks the export half of the "all render paths match
    /// pixel-for-pixel" invariant before the paths are unified.
    /// A wide (16-bit) composite carries the tone at 16-bit precision — the
    /// same curve the operators' input uses, scaled to `[0, 65535]` — and a
    /// TIFF written from it is single-channel 16-bit. Two source values one
    /// 8-bit level apart in the window stay distinct, where the 8-bit
    /// composite has to merge them.
    #[test]
    fn wide_composite_keeps_16_bit_tone() {
        use tiff::decoder::{Decoder, DecodingResult};
        let v: Vec<u16> = vec![0, 100, 101, 1000];
        let frame = Arc::new(FrameData::new([4, 1], 1, Samples::U16(v.clone())));
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(4.0, 1.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(2.0, 0.5),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None,
            1,
            true,
            0,
            ExportSource::Still(frame.clone()),
        );
        pane.window = Some(Curve::linear(0.0, 1000.0));
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 4,
            out_h: 1,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let narrow = plan.compose(0);
        plan.set_wide(true);
        let wide = plan.compose16(0);
        let map = Curve::linear(0.0, 1000.0).map_u16();
        for (i, &s) in v.iter().enumerate() {
            assert_eq!(wide[i * 4..i * 4 + 3], [map(s as f32); 3], "pixel {i}");
            assert_eq!(wide[i * 4 + 3], u16::MAX);
        }
        assert_eq!(narrow[4], narrow[8], "8-bit merges 100 and 101");
        assert_ne!(wide[4], wide[8], "16-bit keeps them apart");

        let path = std::env::temp_dir().join("cim_tiff_wide_test.tif");
        let mut out = TiffWriter::start(&path, 4, 1, 2).expect("start");
        out.write_frame(&Composite::U16(wide.clone()))
            .expect("page");
        out.finish().expect("finish");
        let mut dec = Decoder::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(dec.colortype().unwrap(), tiff::ColorType::Gray(16));
        let DecodingResult::U16(px) = dec.read_image().unwrap() else {
            panic!("16-bit")
        };
        assert_eq!(
            px,
            wide.as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[0])
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn full_frame_export_matches_lut_render() {
        // u16 ramp with tail outliers so the 0.5% clip actually cuts values.
        let mut v: Vec<u16> = (0..16 * 8).map(|i| 1000 + (i as u16) * 300).collect();
        v[0] = 0;
        v[127] = 65535;
        let frame = Arc::new(FrameData::new([16, 8], 1, Samples::U16(v)));

        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(16.0, 8.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(8.0, 4.0),
            needs_fit: false,
        };
        let pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            Some(0.5), // clip on, non-default percentile
            1,
            true,
            0,
            ExportSource::Still(frame.clone()),
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 16,
            out_h: 8,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 1,
        };
        let buf = plan.compose(0);

        let (lo, hi) = frame.clip_bounds(0.5);
        let mut reference = Vec::new();
        frame.render_into(lo, hi, &mut reference);
        for i in 0..16 * 8 {
            assert_eq!(
                buf[i * 4..i * 4 + 3],
                reference[i * 4..i * 4 + 3],
                "pixel {i}"
            );
        }
    }

    /// The same 1:1 check as `full_frame_export_matches_lut_render`, but on an
    /// output big enough to take the **parallel** composite path
    /// (`PAR_MIN_PX`) — the other export tests are all 16×8 and only ever
    /// exercise the serial loop.
    ///
    /// Composing under several thread counts pins two things at once: that the
    /// row split reproduces the serial mapping pixel for pixel (against the LUT
    /// render, an independent reference), and that no row is skipped or written
    /// twice however rayon divides the buffer.
    #[test]
    fn par_composite_matches_serial_composite() {
        // 256x128 = 32768 output pixels, past `PAR_MIN_PX`. Zoom 1 and a region
        // matching the image means output pixel i is source pixel i.
        let (w, h) = (256usize, 128usize);
        let mut v: Vec<u16> = (0..w * h).map(|i| ((i * 7919) % 65536) as u16).collect();
        v[0] = 0;
        v[w * h - 1] = 65535;
        let frame = Arc::new(FrameData::new([w, h], 1, Samples::U16(v)));

        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(w as f32 / 2.0, h as f32 / 2.0),
            needs_fit: false,
        };
        let compose = || {
            let mut plan = ExportPlan {
                panes: vec![ExportPane::new(
                    view,
                    ContrastMode::Linear,
                    false,
                    None,
                    1,
                    true,
                    0,
                    ExportSource::Still(frame.clone()),
                )],
                layout: ExportLayout::Single(0, cell),
                control: None,
                region: cell,
                out_w: w,
                out_h: h,
                labels: Vec::new(),
                label_style: LabelStyle::default(),
                start: 0,
                total: 1,
            };
            plan.compose(0)
        };

        // `clip: None` on the pane means the full range, as here.
        let (lo, hi) = frame.display_bounds(false);
        let mut reference = Vec::new();
        frame.render_into(lo, hi, &mut reference);

        for threads in [1, 2, 3, 8] {
            let buf = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("build pool")
                .install(compose);
            for i in 0..w * h {
                assert_eq!(
                    buf[i * 4..i * 4 + 3],
                    reference[i * 4..i * 4 + 3],
                    "pixel {i}, {threads} threads"
                );
            }
        }
    }

    /// Full compose → ffmpeg encode of a few frames. Skips gracefully only if
    /// ffmpeg is unavailable (e.g. CI without ffmpeg).
    #[test]
    fn export_single_pane_mp4() {
        let dir = crate::testutil::fixture_dir("export_mp4");
        let src = dir.join("seq.tif");
        crate::testutil::write_multipage_tiff_u16(&src, &[[64, 48]; 4]);
        let area = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(320.0, 240.0));
        let frame0 = SeqReader::open(&src)
            .expect("open")
            .decode(0)
            .expect("decode page 0")
            .expect("page 0 exists");
        let mut view = ViewTransform::default();
        view.fit(frame0.size, area);

        let pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no clip
            4,
            true,
            0,
            ExportSource::Seq {
                path: src,
                entry: Default::default(),
            },
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, area),
            control: None,
            region: area,
            out_w: 160,
            out_h: 120,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 4,
        };

        let out = std::env::temp_dir().join("cim_plan_test.mp4");
        let mut enc = match Encoder::start(&out, 160, 120, 12.0, 28) {
            Ok(e) => e,
            Err(_) => return, // ffmpeg not installed
        };
        for t in 0..plan.total {
            let buf = plan.compose(t);
            assert_eq!(buf.len(), 160 * 120 * 4);
            enc.write_frame(&Composite::U8(buf)).expect("write frame");
        }
        enc.finish().expect("ffmpeg finish");
        assert!(out.metadata().map(|m| m.len() > 0).unwrap_or(false));
    }

    /// Composing from a video source decodes through the persistent
    /// `VideoReader` and yields the source's own pixels. Skips without ffmpeg.
    #[test]
    fn export_composes_from_a_video_source() {
        let dir = crate::testutil::fixture_dir("export_video");
        let src = dir.join("clip.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc=size=64x48:rate=10:duration=1")
            .args(["-pix_fmt", "yuv420p"])
            .arg(&src)
            .stdin(Stdio::null())
            .status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            return; // ffmpeg not installed
        }

        // A 1:1 view of the whole frame: each output pixel is a source pixel.
        let area = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(64.0, 48.0));
        let mut view = ViewTransform::default();
        view.fit([64, 48], area);
        let pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None,
            10,
            true,
            0,
            ExportSource::Video { path: src.clone() },
        );
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, area),
            control: None,
            region: area,
            out_w: 64,
            out_h: 48,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 3,
        };

        let mut composed = Vec::new();
        for t in 0..plan.total {
            let buf = plan.compose(t);
            assert_eq!(buf.len(), 64 * 48 * 4);
            composed.push(buf);
        }
        assert_ne!(composed[0], composed[2], "frames must differ (testsrc)");
        // Frame 2's RGB must match the reader's own decode of frame 2 (an 8-bit
        // frame renders 1:1 through the full-range LUT).
        let mut reader = crate::media::VideoReader::open(&src).expect("open");
        let f2 = reader.decode(2).expect("decode").expect("frame 2");
        let crate::media::Samples::U8(raw) = &f2.samples else {
            panic!("expected u8 samples");
        };
        for i in 0..64 * 48 {
            assert_eq!(
                composed[2][i * 4..i * 4 + 3],
                raw[i * 3..i * 3 + 3],
                "pixel {i}"
            );
        }
    }

    /// A binary Compute pane exports as a *live* computation, not a frozen
    /// still: `ExportSource::Computed` re-runs `combine_frames` per exported
    /// frame, so a sequence minus a still animates. The composed pixels must
    /// equal the same subtraction done by hand on each page — the parity that
    /// keeps the export equal to the view.
    #[test]
    fn computed_source_recomputes_every_exported_frame() {
        let dir = crate::testutil::fixture_dir("export_computed");
        let seq = dir.join("seq.tif");
        // Three pages, each offset by k*1000 — so A − B differs frame to frame.
        crate::testutil::write_multipage_tiff_u16(&seq, &[[8, 4]; 3]);

        // B is a one-frame still (the "mean" case): applied to every A frame.
        let still = Arc::new(FrameData::new([8, 4], 1, Samples::U16(vec![100u16; 32])));
        let area = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(8.0, 4.0));
        let mut view = ViewTransform::default();
        view.fit([8, 4], area);

        let make_source = || ExportSource::Computed {
            kind: crate::media::Reduce::Sub,
            a: Box::new(SourceInput::new(
                ExportSource::Seq {
                    path: seq.clone(),
                    entry: Default::default(),
                },
                3,
                true,
                0,
            )),
            // A still spans one frame, so it pairs with every frame of A.
            b: Box::new(SourceInput::new(
                ExportSource::Still(still.clone()),
                1,
                true,
                0,
            )),
        };
        let source = make_source();
        // The Compute pane itself passes `t` through (count = its input span).
        let pane = ExportPane::new(view, ContrastMode::Linear, false, None, 3, true, 0, source);
        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, area),
            control: None,
            region: area,
            out_w: 8,
            out_h: 4,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 3,
        };

        let mut reader = SeqReader::open(&seq).expect("open seq");
        for t in 0..plan.total {
            let buf = plan.compose(t);
            assert_eq!(buf.len(), 8 * 4 * 4);
            // Ground truth: this page minus the still, rendered the same way.
            let page = Arc::new(reader.decode(t).expect("decode").expect("page"));
            let want = crate::media::combine_frames(&page, &still, crate::media::Reduce::Sub)
                .expect("combine");
            let rgba = want.render_rgba(false); // full range, matching `clip: None`
            for i in 0..8 * 4 {
                assert_eq!(
                    buf[i * 4..i * 4 + 3],
                    rgba[i * 4..i * 4 + 3],
                    "t {t} px {i}"
                );
            }
        }

        // The point of the exercise: the computed *values* move frame to frame.
        // (The composed pixels can't show that here — the fixture's pages differ
        // by a constant, which the float auto-range normalises away.)
        let mut src = make_source();
        let (mut r, mut f) = (None, None);
        let vals: Vec<Vec<f32>> = (0..3)
            .map(|t| {
                decode_source(&mut src, t, &mut r, &mut f)
                    .expect("computed frame")
                    .color_f32()
                    .1
            })
            .collect();
        assert_ne!(vals[0], vals[1]);
        assert_ne!(vals[1], vals[2]);
    }

    /// A "Share clip" pane's window is recomputed from the Control media **per
    /// exported frame** (not frozen once), so an animated Control is tracked — and
    /// the window equals the Control frame's own clip bounds each time. The two
    /// Control pages have different value ranges, so the two windows must differ.
    #[test]
    fn share_clip_window_tracks_control_per_frame() {
        let dir = crate::testutil::fixture_dir("export_share_clip");
        let ctrl_path = dir.join("control.tif");
        // Two pages with distinct data (page k offset by k*1000), so their clip
        // bounds differ frame to frame.
        crate::testutil::write_multipage_tiff_u16(&ctrl_path, &[[16, 8]; 2]);

        // The share_clip pane's own frame is irrelevant to the window (the Control
        // supplies it); a small still is enough to compose.
        let frame = Arc::new(FrameData::new([4, 4], 1, Samples::U16(vec![500u16; 16])));
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::new(4.0, 4.0));
        let view = ViewTransform {
            zoom: 1.0,
            center: Vec2::new(2.0, 2.0),
            needs_fit: false,
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            None, // no own clip — the Control's window drives it
            1,
            true,
            0,
            ExportSource::Still(frame),
        );
        pane.share_clip = true;

        let mut plan = ExportPlan {
            panes: vec![pane],
            layout: ExportLayout::Single(0, cell),
            control: None,
            region: cell,
            out_w: 4,
            out_h: 4,
            labels: Vec::new(),
            label_style: LabelStyle::default(),
            start: 0,
            total: 2,
        };
        // Control: the 2-page sequence, temporally synced, clip on (non-default
        // percentile so it computes fresh), whole frame.
        plan.set_share_clip_control(
            ExportSource::Seq {
                path: ctrl_path.clone(),
                entry: Default::default(),
            },
            2,
            true,
            0,
            Some(0.5),
            None,
        );

        // Expected per-frame windows = each Control page's own clip bounds.
        let mut reader = SeqReader::open(&ctrl_path).expect("open control");
        let want0 = reader
            .decode(0)
            .expect("dec0")
            .expect("page0")
            .clip_bounds(0.5);
        let want0 = Curve::linear(want0.0, want0.1);
        let want1 = reader
            .decode(1)
            .expect("dec1")
            .expect("page1")
            .clip_bounds(0.5);
        let want1 = Curve::linear(want1.0, want1.1);
        assert_ne!(
            want0, want1,
            "control pages must differ so the test is meaningful"
        );

        plan.compose(0);
        assert_eq!(plan.panes[0].window, Some(want0), "frame 0 window");
        plan.compose(1);
        assert_eq!(
            plan.panes[0].window,
            Some(want1),
            "frame 1 window recomputed"
        );
    }
}
