//! The export panel: building an `ExportPlan` from live app state, running it on
//! a background thread (compose + ffmpeg encode), and the export window UI. The
//! composition and ffmpeg encoding live in `crate::export`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use super::canvas::paint_rotated_about;
use super::*;
use crate::export::Span;

/// An in-progress export: a worker thread that owns the encoder + snapshotted
/// plan and composites/encodes every frame off the UI thread. The UI polls
/// `progress` for the bar and flips `cancel` to stop it; `handle` yields the
/// final outcome once the thread ends.
pub(super) struct ExportRun {
    handle: Option<thread::JoinHandle<ExportOutcome>>,
    progress: Arc<AtomicUsize>, // frames written so far
    cancel: Arc<AtomicBool>,
    total: usize,
    path: String,
}

/// What `export_control_snapshot` hands to `ExportPlan::set_share_clip_control`:
/// the Control media's `(source, frame count, temporal sync, own frame, tone
/// stretch, region, (rotation, flip, DAI angle per frame))`.
type ControlSnapshot = (
    ExportSource,
    Span,
    bool,
    usize,
    crate::tone::Stretch,
    Option<media::Zone>,
    (f32, [bool; 2], Vec<f32>),
);

/// Pane geometry the label preview draws from, in **composition space** (the
/// space `export_canvas` and the plan's cells live in). Built by
/// `CimApp::preview_geom` to mirror `ExportPlan::label_rects` exactly.
struct PreviewGeom {
    /// The rect the pane's label is anchored within — its packed grid cell, the
    /// single image area, or its side of the A/B wipe.
    label: Rect,
    /// The part of `label` the pane's image actually covers. Equal to `label`
    /// everywhere except A/B, where the two sides share the full image area and
    /// a side can be part background.
    image: Rect,
    /// The image-space (source pixel) rect drawn onto `image`.
    uv: Rect,
}

/// What the current output name exports to (chosen by its file extension).
#[derive(PartialEq)]
pub(super) enum ExportFormat {
    Video, // .mp4 (or a bare name) → ffmpeg H.264
    Tiff,  // .tif / .tiff → one page per frame of the range (one page = a still)
    Image, // .png / .jpg / .jpeg → one composited still
}

/// How a finished export thread ended.
enum ExportOutcome {
    Done(usize), // frames written
    Cancelled,
    Failed(String),
}

/// Worker body: compose + encode every frame into `enc` (ffmpeg, or a TIFF
/// stack), publishing progress and honouring a cancel request between frames.
/// Runs on its own thread. `wide` composes at 16 bits per channel (a high-depth
/// TIFF; the plan must have been [`ExportPlan::set_wide`]).
///
/// **Pipelined**: composition runs on a second thread, double-buffered against
/// the encode through a bounded channel (capacity 1 → at most two frames in
/// flight), so frame `t+1` composes while ffmpeg encodes `t` — the export runs
/// at the pace of the slower of the two stages instead of their sum. The
/// composer owns the plan; this thread owns the encoder.
fn run_export(
    mut enc: Box<dyn export::FrameSink>,
    mut plan: ExportPlan,
    wide: bool,
    total: usize,
    progress: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
) -> ExportOutcome {
    let (tx, rx) = std::sync::mpsc::sync_channel::<export::Composite>(1);
    let cancel2 = Arc::clone(&cancel);
    let composer = thread::spawn(move || {
        for t in 0..total {
            if cancel2.load(Ordering::Relaxed) {
                return; // cancelled: stop composing
            }
            // On the budgeted rayon pool: the composite splits by row and each
            // pane's render splits internally, so an export must not be able to
            // take the whole machine (`crate::cpu`).
            let buf = crate::cpu::install(|| {
                if wide {
                    export::Composite::U16(plan.compose16(t))
                } else {
                    export::Composite::U8(plan.compose(t))
                }
            });
            if tx.send(buf).is_err() {
                return; // encoder side bailed (write error / cancel): stop
            }
        }
    });
    let outcome = (|| {
        for t in 0..total {
            let Ok(buf) = rx.recv() else {
                // The composer only stops sending early on a cancel.
                enc.kill();
                return ExportOutcome::Cancelled;
            };
            if cancel.load(Ordering::Relaxed) {
                enc.kill();
                return ExportOutcome::Cancelled;
            }
            if let Err(e) = enc.write_frame(&buf) {
                enc.kill();
                return ExportOutcome::Failed(t!("export.failed", err = e).into_owned());
            }
            progress.store(t + 1, Ordering::Relaxed);
        }
        match enc.finish() {
            Ok(()) => ExportOutcome::Done(total),
            Err(e) => ExportOutcome::Failed(e),
        }
    })();
    // Unblock a composer stuck in `send` on the (bounded) channel before joining
    // it — on an early exit above nothing would ever `recv` again.
    drop(rx);
    let _ = composer.join();
    outcome
}

/// Rasterize one label to a coverage bitmap through **egui's own font atlas**, so
/// the burnt-in text matches the UI font exactly.
///
/// The atlas is rasterized at `pixels_per_point`, so asking for a font size of
/// `size_px / ppp` *points* puts glyphs in the atlas at exactly `size_px` pixels
/// — the blit is then 1:1, with no resampling of the glyph coverage. Laying the
/// text out is what adds its glyphs to the atlas, hence the image is fetched
/// after (a second `ctx.fonts` call: the first still holds the lock).
fn rasterize_label(ctx: &egui::Context, text: &str, size_px: f32) -> Option<LabelBitmap> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let ppp = ctx.pixels_per_point().max(0.1);
    let size = size_px.clamp(LabelStyle::MIN_SIZE, LabelStyle::MAX_SIZE) / ppp;
    let galley = ctx.fonts_mut(|f| {
        f.layout_no_wrap(
            text.to_owned(),
            FontId::proportional(size),
            Color32::WHITE, // colour is applied when blending, not here
        )
    });
    let atlas = ctx.fonts_mut(|f| f.image());
    let (aw, ah) = (atlas.resolution()[0], atlas.resolution()[1]);
    let (w, h) = (
        (galley.size().x * ppp).ceil() as usize + 2,
        (galley.size().y * ppp).ceil() as usize + 2,
    );
    if w == 0 || h == 0 {
        return None;
    }
    let mut alpha = vec![0u8; w * h];
    for row in &galley.rows {
        for g in &row.glyphs {
            let uv = g.uv_rect;
            if uv.is_nothing() {
                continue; // whitespace
            }
            let dx = ((g.pos.x + uv.offset.x) * ppp).round() as i64;
            let dy = ((g.pos.y + uv.offset.y) * ppp).round() as i64;
            let (sw, sh) = (
                (uv.max[0] - uv.min[0]) as usize,
                (uv.max[1] - uv.min[1]) as usize,
            );
            for sy in 0..sh {
                let ay = uv.min[1] as usize + sy;
                let ty = dy + sy as i64;
                if ay >= ah || ty < 0 || ty >= h as i64 {
                    continue;
                }
                for sx in 0..sw {
                    let ax = uv.min[0] as usize + sx;
                    let tx = dx + sx as i64;
                    if ax >= aw || tx < 0 || tx >= w as i64 {
                        continue;
                    }
                    let cov = atlas.pixels()[ay * aw + ax].a();
                    // Glyph boxes can touch; keep the strongest coverage.
                    let d = &mut alpha[ty as usize * w + tx as usize];
                    *d = (*d).max(cov);
                }
            }
        }
    }
    Some(LabelBitmap { w, h, alpha })
}

/// A media name without its file extension — the default export label. The
/// extension is the last `.` followed by 1–5 alphanumerics (at least one a
/// letter, so a version like `v1.0` survives) that end the name or
/// are followed by a space, `,` or `(`, so the decorated names keep their tail:
/// `tile.jp2 (1/8)` → `tile (1/8)`, a sequence token `img_%04u.tif,0,99` →
/// `img_%04u,0,99`. A leading dot (`.hidden`) is not an extension.
fn strip_extension(name: &str) -> String {
    for (i, _) in name.match_indices('.').rev() {
        if i == 0 {
            break;
        }
        let rest = &name[i + 1..];
        let len = rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        let ends = rest[len..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == ',' || c == '(');
        let ext = &rest[..len];
        if (1..=5).contains(&len) && ext.chars().any(|c| c.is_ascii_alphabetic()) && ends {
            return format!("{}{}", &name[..i], &rest[len..]);
        }
    }
    name.to_owned()
}

/// Human-readable name of a label position (the 3×3 selector's hover text).
fn anchor_name(a: LabelAnchor) -> String {
    match a {
        LabelAnchor::TopLeft => t!("export.anchor_top_left"),
        LabelAnchor::TopCenter => t!("export.anchor_top_center"),
        LabelAnchor::TopRight => t!("export.anchor_top_right"),
        LabelAnchor::MidLeft => t!("export.anchor_mid_left"),
        LabelAnchor::Center => t!("export.anchor_center"),
        LabelAnchor::MidRight => t!("export.anchor_mid_right"),
        LabelAnchor::BottomLeft => t!("export.anchor_bottom_left"),
        LabelAnchor::BottomCenter => t!("export.anchor_bottom_center"),
        LabelAnchor::BottomRight => t!("export.anchor_bottom_right"),
    }
    .into_owned()
}

/// Output height an export may ask for, in pixels — one range for the panel's
/// field and the `--export-height` flag, so a launch value isn't silently
/// clamped the moment the panel shows it.
const OUT_HEIGHT: std::ops::RangeInclusive<u32> = 2..=16384;
/// Export frame rate, likewise shared by the panel and `--fps`.
const EXPORT_FPS: std::ops::RangeInclusive<f32> = 1.0..=240.0;

impl CimApp {
    pub(super) fn toggle_export(&mut self) {
        self.export.show = !self.export.show;
        if self.export.show && std::mem::take(&mut self.export.primed) {
            // A command line already chose the layout and the file.
        } else if self.export.show {
            self.export.mode = self.mode; // default to what's on screen
                                          // Default the format to what's being exported: MP4 when anything in
                                          // the output moves, a PNG still when it's all images.
            let video = self
                .export_participants()
                .into_iter()
                .any(|i| self.panes[i].media.is_sequence() || self.export_timeline(i).0.count > 1);
            self.export.name = name_for_format(&self.export.name, video);
        } else {
            // Panel closed mid-selection: abandon it and restore the view.
            self.cancel_region_select();
        }
    }

    /// Abandon an in-progress export-region selection, restoring the view mode it
    /// forced to Single. A no-op when not selecting. Must run on **every** way the
    /// export panel closes — the toolbar toggle *and* the window's title-bar ✕ —
    /// or `selecting_region` stays stuck true and keeps suppressing pane
    /// interaction (rotate / reorder / focus) after the panel is gone.
    pub(super) fn cancel_region_select(&mut self) {
        if !self.export.selecting {
            return;
        }
        self.export.selecting = false;
        self.export.sel_start = None;
        self.export.sel_rect = None;
        if let Some(m) = self.export.pre_select_mode.take() {
            self.mode = m;
        }
    }

    /// The export source for pane `idx` (how its frames are decoded at export).
    ///
    /// A **generated Compute pane** (add / subtract / FFT) becomes an
    /// `ExportSource::Computed` over its inputs' own export sources, so the export recomputes it per frame exactly
    /// as the live pane does (§ the export/view parity rule). The reductions
    /// can't be replayed that way — they reduce whatever is *resident* — so they
    /// fall through to the `Still` snapshot of the result now on screen, which is
    /// precisely what the view shows.
    fn export_source(&self, idx: usize) -> ExportSource {
        let source = self.export_source_native(idx);
        // A Scaled pane's decoded frames get the live pane's resample. Its
        // `Still` snapshot is taken from the (already scaled) resident frame.
        match self.panes[idx].media.scale_to() {
            Some(size) if !matches!(source, ExportSource::Still(_)) => ExportSource::Scaled {
                inner: Box::new(source),
                size,
            },
            _ => source,
        }
    }

    /// [`Self::export_source`] before any Scale is applied.
    fn export_source_native(&self, idx: usize) -> ExportSource {
        let p = &self.panes[idx];
        if let Some(c) = p
            .compute
            .as_ref()
            .filter(|c| c.computed && c.kind.is_generated())
        {
            let a = c.source_id.and_then(|id| self.export_input(id));
            let b = c.source_b.and_then(|id| self.export_input(id));
            if let Some(a) = a {
                if !c.kind.is_binary() || b.is_some() {
                    return ExportSource::Computed {
                        kind: c.kind,
                        opts: c.gen_opts(),
                        a: Box::new(a),
                        // FFT reads A only (its `source_b` is never set).
                        b: b.filter(|_| c.kind.is_binary()).map(Box::new),
                    };
                }
            }
        }
        if let Some((files, map)) = p.media.concat_layout() {
            // Concatenation of multi-page TIFFs: hand export the files + the
            // discovered global→(file,page) map so it composites the same
            // continuous timeline (Load-all first to export it in full).
            ExportSource::Concat { files, map }
        } else {
            match p.media.decode_job(0) {
                Some(media::DecodeReq::Tiff { path, entry, .. }) => {
                    ExportSource::Seq { path, entry }
                }
                Some(media::DecodeReq::Video { path, .. }) => ExportSource::Video { path },
                Some(media::DecodeReq::Plugin { plugin, path, .. }) => {
                    ExportSource::Plugin { plugin, path }
                }
                // A numbered still sequence: hand export its frame file list.
                Some(media::DecodeReq::File(_)) => match &p.source {
                    Source::Sequence { files, .. } => ExportSource::Files {
                        paths: files.clone(),
                    },
                    _ => {
                        ExportSource::Still(p.media.resident(0).expect("sequence frame 0 resident"))
                    }
                },
                // A still — or a generated add/sub sequence whose sources are
                // gone, which can only be snapshotted as the frame it shows.
                None => ExportSource::Still(
                    p.media
                        .resident(self.frame_disp(idx))
                        .or_else(|| p.media.resident(0))
                        .unwrap_or_else(|| std::sync::Arc::new(media::placeholder_frame())),
                ),
            }
        }
    }

    /// One input of a Compute pane, by source pane id: its export source plus the
    /// timeline mapping that picks the frame it *shows* — the export mirror of
    /// `frame_disp`. `None` when the source pane is gone.
    pub(super) fn export_input(&self, src_id: u64) -> Option<SourceInput> {
        let i = self.panes.iter().position(|p| p.id == src_id)?;
        let (count, sync) = self.export_timeline(i);
        Some(SourceInput::new(
            self.export_source(i),
            count,
            sync,
            self.panes[i].frame,
        ))
    }

    /// Pane `idx`'s `(frame count, temporal sync)` as the export timeline sees
    /// it. Normally the media's own values — but a Compute pane's media is a
    /// one-frame result that *tracks* its inputs, so it spans the longest of them
    /// and always follows `t` (each input's own sync flag then decides whether it
    /// moves). Without this a Compute pane would map every `t` to frame 0 and the
    /// exported video would hold one image.
    pub(super) fn export_timeline(&self, idx: usize) -> (Span, bool) {
        let p = &self.panes[idx];
        let Some(c) = p
            .compute
            .as_ref()
            .filter(|c| c.computed && (c.kind.is_generated() || c.kind.is_surface()))
        else {
            let span = Span {
                count: p.media.frame_count(),
                map: self.time_map(idx).cloned(),
            };
            return (span, p.sync_temporal);
        };
        let span = |id: Option<u64>| -> usize {
            let Some(i) = id.and_then(|id| self.panes.iter().position(|p| p.id == id)) else {
                return 1;
            };
            // A pinned (unsynced) input never advances, so it spans one frame.
            let (span, sync) = self.export_timeline(i);
            match &span.map {
                _ if !sync => 1,
                Some(m) => m.reach(span.count).min(m.len()),
                None => span.count,
            }
        };
        // (A B left over from the form doesn't count for FFT, which reads A.)
        let b = c.source_b.filter(|_| c.kind.is_binary());
        (span(c.source_id).max(span(b)).max(1).into(), true)
    }

    /// Snapshot a participating pane for the export plan, including its mask
    /// overlay (sourced from the referenced mask pane) so the export matches
    /// what's on screen.
    pub(super) fn export_pane(&self, idx: usize) -> ExportPane {
        let p = &self.panes[idx];
        // Snapshot the clip through the same rule the live render uses.
        let clip = crate::tone::stretch(self.visual(idx).contrast, &self.visual(idx).tone);
        let (count, sync) = self.export_timeline(idx);
        let mut pane = ExportPane::new(
            *self.view_ref(idx),
            self.visual(idx).contrast,
            self.visual(idx).details,
            clip,
            count,
            sync,
            p.frame,
            self.export_source(idx),
        );
        // "Share clip" locks the bounds to the Control media's. Rather than
        // freeze a single snapshot, flag the pane so `ExportPlan::compose`
        // recomputes the shared window from the Control's frame every exported
        // frame (matching the live view). The plan attaches the Control source.
        {
            let t = self.visual(idx).tone;
            // A fixed window (a manual curve, global statistics over the frames
            // in memory) is pinned as the live one; a per-frame one is
            // recomputed per exported frame — the Control's, under Share clip,
            // which the plan attaches.
            let shared = self.shares_control_tone(idx);
            let from = if shared {
                self.control.min(self.panes.len() - 1)
            } else {
                idx
            };
            match self.own_window(from) {
                ToneWindow::Fixed(curve) => pane.window = Some(curve),
                ToneWindow::Frame { .. } => pane.share_clip = shared,
            }
            if self.visual(idx).contrast == ContrastMode::Colormap {
                pane.palette = Some(t.palette);
            }
            // The operators' construction parameters, as the view builds them.
            pane.op_params = t.op_params;
            pane.invert = t.invert;
            pane.keep = !t.bits_off;
        }
        // Same region the live bounds are computed over (export crop → stats
        // region → none), so a region-pinned tone survives the export.
        pane.region = self.tone_region(idx);
        pane.rotation = self.rotation_of(idx).to_radians();
        pane.flip = self.flip_of(idx);
        pane.dai_rotation = self.dai_rotation_track(idx);
        // Use the effective overlay (shared when the pane is tone-synced), and
        // skip what prepare_overlay skips: mask panes (they don't take an overlay),
        // a hidden overlay, and the overlay's own source pane.
        if let Some(ov) = self
            .visual(idx)
            .overlay
            .filter(|o| o.shown && o.src_id != p.id && !p.media.is_mask())
        {
            if let Some(m) = self.panes.iter().position(|q| q.id == ov.src_id) {
                let mp = &self.panes[m];
                let (ocount, osync) = self.export_timeline(m);
                pane.set_overlay(
                    self.export_source(m),
                    ocount,
                    osync,
                    mp.frame,
                    [ov.color.r(), ov.color.g(), ov.color.b()],
                    (ov.opacity.clamp(0.0, 1.0) * 255.0) as u8,
                );
            }
        }
        pane
    }

    /// Pane `idx` snapshotted for an export that samples it through `area` (its
    /// view reference) at `k` output pixels per composition unit. A **Surface**
    /// pane has no image to sample: it exports as its current view, redrawn
    /// for each exported frame from the frame its source shows then
    /// (`surface_draw` — the pane's own shapes) into a frame covering `area`,
    /// passed through untouched (an identity tone), with a view that maps
    /// `area` onto it. Everything else is `export_pane`.
    fn export_pane_in(&self, ctx: &egui::Context, idx: usize, area: Rect, k: f32) -> ExportPane {
        let surface = self
            .is_surface(idx)
            .then(|| {
                let c = self.panes[idx].compute.as_ref()?;
                let input = self.export_input(c.source_id?)?;
                let (draw, size) = self.surface_draw(ctx, idx, area, k)?;
                Some((input, draw, size))
            })
            .flatten();
        let Some((input, draw, [w, h])) = surface else {
            let mut pane = self.export_pane(idx);
            pane.layers = self.export_layers(ctx, idx);
            pane.plugin_layers = self.export_plugin_layers(idx);
            return pane;
        };
        let (count, sync) = self.export_timeline(idx);
        let view = ViewTransform {
            zoom: area.width() / w as f32,
            center: Vec2::new(w as f32, h as f32) / 2.0,
            needs_fit: false,
            ..Default::default()
        };
        let mut pane = ExportPane::new(
            view,
            ContrastMode::Linear,
            false,
            crate::tone::Stretch::Full,
            count,
            sync,
            0,
            ExportSource::Surface {
                input: Box::new(input),
                draw,
            },
        );
        pane.window = Some(crate::curve::Curve::linear(0.0, crate::curve::LEVEL_MAX));
        pane
    }

    /// The on-screen rect actually covered by pane `idx`'s image within its view
    /// reference `area_ref` — the image's rect clipped to the visible area, i.e.
    /// content with the surrounding background excluded.
    /// A Surface pane's content is the part of its cell it draws in
    /// (`surface_content`), not the background the cell leaves around it.
    fn pane_content_in(&self, idx: usize, area_ref: Rect) -> Rect {
        if self.is_surface(idx) {
            return self.surface_content(idx, area_ref).unwrap_or(area_ref);
        }
        self.view_ref(idx)
            .image_rect(self.disp_size(idx), area_ref)
            .intersect(area_ref)
    }

    /// Pack each visible pane's on-screen **content** flush into a grid (per-column
    /// widths / per-row heights), removing the inter-cell gaps and the background
    /// margins around each panned/zoomed image. An image smaller than its slot
    /// (a column wider, or a row taller, than it) is **centred** in it, so the
    /// background left around it is balanced on opposite sides. Returns the total composition rect
    /// and the cells (each carrying its slot `place`, view reference `area`, and
    /// the `content` sub-rect shown). `None` when nothing is visible.
    fn packed_grid(&self) -> Option<(Rect, Vec<GridCell>)> {
        let vis = self.visible_indices();
        if vis.is_empty() {
            return None;
        }
        let cells = self.grid_cells(&vis, self.last_area);
        let cols = self.config.max_columns.max(1).min(vis.len()).max(1);
        let rows = vis.len().div_ceil(cols);
        // (media index, content sub-rect, view-reference area) per pane, in order.
        let items: Vec<(usize, Rect, Rect)> = cells
            .iter()
            .map(|&(idx, cell)| (idx, self.pane_content_in(idx, cell), cell))
            .collect();

        let mut col_w = vec![0f32; cols];
        let mut row_h = vec![0f32; rows];
        for (k, (_, content, _)) in items.iter().enumerate() {
            col_w[k % cols] = col_w[k % cols].max(content.width());
            row_h[k / cols] = row_h[k / cols].max(content.height());
        }
        let mut col_x = vec![0f32; cols + 1];
        for i in 0..cols {
            col_x[i + 1] = col_x[i] + col_w[i];
        }
        let mut row_y = vec![0f32; rows + 1];
        for i in 0..rows {
            row_y[i + 1] = row_y[i] + row_h[i];
        }
        let region = Rect::from_min_size(Pos2::ZERO, Vec2::new(col_x[cols], row_y[rows]));
        if !region.is_positive() {
            return None;
        }
        let packed = items
            .into_iter()
            .enumerate()
            .map(|(k, (idx, content, area))| GridCell {
                pane: idx, // remapped to the plan-pane index by the caller
                place: Rect::from_min_size(
                    Pos2::new(
                        col_x[k % cols] + (col_w[k % cols] - content.width()) / 2.0,
                        row_y[k / cols] + (row_h[k / cols] - content.height()) / 2.0,
                    ),
                    content.size(),
                ),
                area,
                content,
            })
            .collect();
        Some((region, packed))
    }

    /// Pane `idx`'s **grid cell**, the rect its view samples through in Grid mode
    /// (`grid_cells` — the same call `packed_grid` makes in bulk).
    fn export_grid_cell(&self, idx: usize) -> Rect {
        self.grid_cells(&self.visible_indices(), self.last_area)
            .into_iter()
            .find(|&(i, _)| i == idx)
            .map_or(self.last_area, |(_, cell)| cell)
    }

    /// Split `r` at `ab_split`, returning the side pane `idx` occupies in A/B.
    fn ab_side_of(&self, idx: usize, r: Rect) -> Rect {
        let mid = r.min.x + self.ab_split.clamp(0.02, 0.98) * r.width();
        if idx == self.slot_b && idx != self.slot_a {
            Rect::from_min_max(Pos2::new(mid, r.min.y), r.max)
        } else {
            Rect::from_min_max(r.min, Pos2::new(mid, r.max.y))
        }
    }

    /// The image-space rect a composition/screen rect samples from pane `idx`,
    /// through its view referenced to `area` (the export's `screen_to_img`).
    fn content_uv(&self, idx: usize, content: Rect, area: Rect) -> Rect {
        let vt = self.view_ref(idx);
        Rect::from_min_max(
            vt.screen_to_img(content.min, area).to_pos2(),
            vt.screen_to_img(content.max, area).to_pos2(),
        )
    }

    /// Everything the label preview needs about pane `idx`, in **composition
    /// space** — the live mirror of `ExportPlan::label_rects` plus what fills the
    /// rect it names. See [`PreviewGeom`]: the label rect, the part of it the
    /// pane's image covers, and the image-space rect drawn there.
    ///
    /// Both halves of the preview's fidelity hang off this. The **box** takes the
    /// label rect's shape, and the **label's size and position** are relative to
    /// that rect — which in a multi-row grid is a *fraction* of the output, so
    /// scaling the text by the full output height (as if the cell were the whole
    /// frame) undersizes it by the row count and drags the margins with it.
    fn preview_geom(&self, idx: usize) -> Option<PreviewGeom> {
        let area = self.single_area();
        // With a crop every pane's view is `region_view(reg)`, so the crop fills
        // its cell exactly 1:1 — the cell *is* the crop.
        if let Some(reg) = self.export.region {
            let cell = Rect::from_min_size(Pos2::ZERO, reg.size());
            let (label, uv) = match self.export.mode {
                // The wipe halves the cell, and (being 1:1) the same fraction of
                // the crop in image space.
                Mode::Ab => (self.ab_side_of(idx, cell), self.ab_side_of(idx, reg)),
                Mode::Grid | Mode::Single => (cell, reg),
            };
            return label.is_positive().then_some(PreviewGeom {
                label,
                image: label,
                uv,
            });
        }
        match self.export.mode {
            Mode::Grid => {
                // Packed flush: the cell is exactly the pane's content, so the
                // label rect and the image are one and the same rect.
                let cell = self.export_grid_cell(idx);
                let content = self.pane_content_in(idx, cell);
                let place = Rect::from_min_size(Pos2::ZERO, content.size());
                place.is_positive().then(|| PreviewGeom {
                    label: place,
                    image: place,
                    uv: self.content_uv(idx, content, cell),
                })
            }
            Mode::Single => {
                // The region *is* the content, so the label rect is too.
                let content = self.pane_content_in(idx, area);
                content.is_positive().then(|| PreviewGeom {
                    label: content,
                    image: content,
                    uv: self.content_uv(idx, content, area),
                })
            }
            Mode::Ab => {
                // Both sides map through the **whole** area (`draw_ab_side` only
                // *clips* to the half), so the pane's image is its full-area
                // content and it covers just the part of its half it reaches —
                // the one case where the image doesn't fill the label rect.
                let label = self.ab_side_of(idx, area).intersect(self.export_canvas());
                let image = self.pane_content_in(idx, area).intersect(label);
                (label.is_positive() && image.is_positive()).then(|| PreviewGeom {
                    label,
                    image,
                    uv: self.content_uv(idx, image, area),
                })
            }
        }
    }

    /// The cell the export draws Surface pane `idx` into (`export_pane_in`'s
    /// `area`), and the shift from it to the preview's composition space
    /// (`PreviewGeom`): the crop's cell, the packed grid cell (its content
    /// placed at the origin), else the whole area.
    fn surface_export_cell(&self, idx: usize) -> (Rect, Vec2) {
        if let Some(reg) = self.export.region {
            return (Rect::from_min_size(Pos2::ZERO, reg.size()), Vec2::ZERO);
        }
        match self.export.mode {
            Mode::Grid => {
                // The packed slot starts at the content's corner.
                let cell = self.export_grid_cell(idx);
                (cell, -self.pane_content_in(idx, cell).min.to_vec2())
            }
            Mode::Single | Mode::Ab => (self.single_area(), Vec2::ZERO),
        }
    }

    /// Composition-space region covering only image **content** (no surrounding
    /// background) for the current mode — used when no explicit crop is set, so
    /// panning the image into a corner doesn't export the empty background.
    /// `None` when nothing is on screen (falls back to the full area).
    fn content_region(&self) -> Option<Rect> {
        if self.panes.is_empty() {
            return None;
        }
        let area = self.single_area();
        let n = self.panes.len();
        let r = match self.export.mode {
            Mode::Single => {
                let idx = self.current.min(n - 1);
                self.pane_content_in(idx, area)
            }
            Mode::Ab => {
                let a = self.slot_a.min(n - 1);
                let b = self.slot_b.min(n - 1);
                // A and B share the image area spatially; cover both.
                self.pane_content_in(a, area)
                    .union(self.pane_content_in(b, area))
                    .intersect(area)
            }
            // Grid packs content flush, so its region is the packed total.
            Mode::Grid => return self.packed_grid().map(|(r, _)| r),
        };
        r.is_positive().then_some(r)
    }

    /// The composition-space rect the export renders (fixes the output aspect).
    /// With an image-space crop, panes become cells of exactly the crop's pixel
    /// size laid out side by side; without one it's the image content on screen
    /// (background around a panned/zoomed image is excluded).
    pub(super) fn export_canvas(&self) -> Rect {
        match self.export.region {
            Some(reg) => {
                let (w, h) = (reg.width(), reg.height());
                match self.export.mode {
                    Mode::Grid => {
                        let n = self.visible_indices().len().max(1);
                        let cols = self.config.max_columns.max(1).min(n);
                        let rows = n.div_ceil(cols);
                        Rect::from_min_size(Pos2::ZERO, Vec2::new(cols as f32 * w, rows as f32 * h))
                    }
                    Mode::Single | Mode::Ab => Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)),
                }
            }
            None => self.content_region().unwrap_or(self.last_area),
        }
    }

    /// The panes an export actually composites, by current mode — so a warning /
    /// check only considers media that end up in the output.
    pub(super) fn export_participants(&self) -> Vec<usize> {
        if self.panes.is_empty() {
            return Vec::new();
        }
        let n = self.panes.len();
        match self.export.mode {
            Mode::Grid => self.visible_indices(),
            Mode::Single => vec![self.current.min(n - 1)],
            Mode::Ab => vec![self.slot_a.min(n - 1), self.slot_b.min(n - 1)],
        }
    }

    /// Whether a TIFF export is written at 16 bits per channel: the highest
    /// precision among the exported views — any source deeper than 8 bits, or a
    /// pane running the operators (which work at 16-bit). Otherwise 8-bit,
    /// where 16 would only repeat each level.
    fn export_wide(&self) -> bool {
        self.export_participants().into_iter().any(|i| {
            self.pane_ops_active(i)
                || self
                    .shown_frame(i)
                    .is_some_and(|f| !matches!(f.samples, media::Samples::U8(_)))
        })
    }

    /// Whether the selected export range could still be cut short (or change) by
    /// lazy length discovery — the only case the "not fully loaded" warning is
    /// meaningful. `false` once the chosen range is fully discovered: an explicit
    /// sub-range whose frames every participating sequence has already found needs
    /// no more loading, even if some tail is still undiscovered.
    pub(super) fn export_range_incomplete(&self) -> bool {
        // "All" over a still-discovering timeline is inherently open-ended: the
        // end grows with discovery, so it's never complete until the true end.
        if self.export.range.is_none() && !self.current_at_end() {
            return true;
        }
        // The range as *asked for*, not `export_frames`' clamp to the known
        // timeline: clamped, an end past the frontier became the frontier, so a
        // range reaching beyond what was discovered read as complete and
        // exported only its discovered part (`--export-frames 10,199` exported
        // frame 10 alone).
        let end = match self.export.range {
            Some((_, e)) => e,
            None => self.export_frames().1,
        };
        // Frames are discovered contiguously, so a sequence covers the range once
        // it's at its true end, or has already found a frame at index `end`. A
        // still-discovering pane that hasn't reached `end` yet may still gain
        // frames within the range (changing what it shows there), so warn.
        self.export_participants().iter().any(|&i| {
            let m = &self.panes[i].media;
            // No `frame_count() > 1` test: a still is always `at_end`, and a
            // TIFF that has found only its first page is a sequence all the same.
            let last = match self.panes[i].sync_temporal {
                true => self.timeline_frame(i, end),
                false => end,
            };
            !m.at_end() && m.frame_count() <= last
        })
    }

    /// Inclusive (start, end) of the exported timeline range, clamped to what's
    /// currently known of the timeline. None = start to finish.
    pub(super) fn export_frames(&self) -> (usize, usize) {
        let tl = self.timeline_len().max(1);
        let (s, e) = self.export.range.unwrap_or((0, tl - 1));
        let s = s.min(tl - 1);
        (s, e.clamp(s, tl - 1))
    }

    /// The name burnt in for pane `idx`: its name, less the file extension —
    /// unless the user named the pane (from its header or the label field, which
    /// both set `custom_name`), whose name is used as typed.
    pub(super) fn label_text(&self, idx: usize) -> String {
        let name = self.pane_name(idx);
        if self.panes[idx].custom_name.is_some() {
            name
        } else {
            strip_extension(&name)
        }
    }

    /// Rename pane `idx` from its export label field. A blank name, or the label
    /// it would get un-renamed (with or without the file extension), clears the
    /// custom name so the pane follows its media again — as a header rename.
    fn rename_from_label(&mut self, idx: usize, text: &str) {
        let name = text.trim();
        let own = self.pane_name_unrenamed(idx);
        let is_default = name.is_empty() || name == own || name == strip_extension(&own);
        self.panes[idx].custom_name = (!is_default).then(|| name.to_owned());
    }

    /// The rasterized label for pane `idx`, or `None` when names are off.
    fn export_label(&self, ctx: &egui::Context, idx: usize) -> Option<LabelBitmap> {
        if !self.config.export.labels_on {
            return None;
        }
        rasterize_label(
            ctx,
            &self.label_text(idx),
            self.config.export.label_style.size_px,
        )
    }

    pub(super) fn build_export_plan(&self, ctx: &egui::Context) -> Result<ExportPlan, String> {
        if self.panes.is_empty() {
            return Err(t!("export.err_no_media").into_owned());
        }
        let area = self.last_area;
        if self.export.region.is_none() && area.width() < 2.0 {
            return Err(t!("export.err_view_not_ready").into_owned());
        }
        let crop = self.export.region;
        let region = self.export_canvas();
        let (out_w, out_h) = export::out_dims(region, self.export.out_height);
        // Output pixels per composition unit: the resolution a drawn (Surface)
        // pane is rasterised at, so it reaches the output 1:1.
        let scale = (out_h as f32 / region.height().max(1.0)).clamp(0.25, 8.0);
        // A pane whose view the crop replaces (`region_view`) — a Surface
        // keeps its own, mapping the cell onto its drawing.
        let cropped = |idx: usize, cell: Rect, reg: Rect| {
            let mut pane = self.export_pane_in(ctx, idx, cell, scale);
            if !self.is_surface(idx) {
                pane.view = region_view(reg);
            }
            pane
        };
        let (start, end) = self.export_frames();
        let total = end - start + 1;

        let mut panes = Vec::new();
        // Labels are pushed alongside `panes` in every arm below, so the two
        // vectors stay index-aligned by construction.
        let mut labels: Vec<Option<LabelBitmap>> = Vec::new();
        let mut media: Vec<usize> = Vec::new();
        let layout = match self.export.mode {
            Mode::Grid => {
                let vis = self.visible_indices();
                if vis.is_empty() {
                    return Err(t!("export.err_no_visible").into_owned());
                }
                let mut v = Vec::new();
                if let Some(reg) = crop {
                    // Side-by-side of just the cropped image region: one cell of
                    // the crop's exact pixel size per pane, nothing outside it.
                    let cols = self.config.max_columns.max(1).min(vis.len());
                    for (k, &idx) in vis.iter().enumerate() {
                        let (r, c) = (k / cols, k % cols);
                        let cell = Rect::from_min_size(
                            Pos2::new(c as f32 * reg.width(), r as f32 * reg.height()),
                            reg.size(),
                        );
                        panes.push(cropped(idx, cell, reg));
                        media.push(idx);
                        labels.push(self.export_label(ctx, idx));
                        // Crop already fills the cell 1:1: place = area = content.
                        v.push(GridCell {
                            pane: k,
                            place: cell,
                            area: cell,
                            content: cell,
                        });
                    }
                } else {
                    // No crop: pack each pane's on-screen content flush, so the
                    // export has no background around or between the images.
                    let (_, packed) = self
                        .packed_grid()
                        .ok_or_else(|| t!("export.err_no_visible").into_owned())?;
                    for (k, mut cell) in packed.into_iter().enumerate() {
                        panes.push(self.export_pane_in(ctx, cell.pane, cell.area, scale));
                        media.push(cell.pane);
                        labels.push(self.export_label(ctx, cell.pane));
                        cell.pane = k; // remap media index → plan-pane index
                        v.push(cell);
                    }
                }
                ExportLayout::Grid(v)
            }
            Mode::Single => {
                let idx = self.current.min(self.panes.len() - 1);
                let cell = match crop {
                    Some(reg) => Rect::from_min_size(Pos2::ZERO, reg.size()),
                    None => area,
                };
                panes.push(match crop {
                    Some(reg) => cropped(idx, cell, reg),
                    None => self.export_pane_in(ctx, idx, cell, scale),
                });
                media.push(idx);
                labels.push(self.export_label(ctx, idx));
                ExportLayout::Single(0, cell)
            }
            Mode::Ab => {
                let n = self.panes.len();
                let a = self.slot_a.min(n - 1);
                let b = self.slot_b.min(n - 1);
                let img = match crop {
                    Some(reg) => Rect::from_min_size(Pos2::ZERO, reg.size()),
                    None => area,
                };
                for idx in [a, b] {
                    panes.push(match crop {
                        Some(reg) => cropped(idx, img, reg),
                        None => self.export_pane_in(ctx, idx, img, scale),
                    });
                }
                media.extend([a, b]);
                labels.push(self.export_label(ctx, a));
                labels.push(self.export_label(ctx, b));
                let split_x = img.min.x + self.ab_split.clamp(0.02, 0.98) * img.width();
                ExportLayout::Ab {
                    a: 0,
                    b: 1,
                    img,
                    split_x,
                }
            }
        };

        let has_share_clip = panes.iter().any(|p| p.share_clip);
        let layer_tex = panes
            .iter()
            .any(|p| p.layers.is_some() || p.plugin_layers.is_some())
            .then(|| crate::export::LayerTex {
                atlas: ctx.fonts(|f| f.image()),
                options: ctx.tessellation_options(|o| *o),
            });
        let mut plan = ExportPlan {
            panes,
            media,
            layout,
            control: None,
            region,
            labels,
            label_style: self.config.export.label_style,
            // Taken after every pane's tags are laid out: that is what puts
            // their glyphs in the atlas.
            layer_tex,
            out_w,
            out_h,
            start,
            total,
        };
        // Attach the Control media so its "Share clip" bounds are recomputed per
        // exported frame (the live view does this every frame via `tone_sig`).
        if has_share_clip {
            if let Some((source, count, sync, own, clip, region, orient)) =
                self.export_control_snapshot()
            {
                plan.set_share_clip_control(source, count, sync, own, clip, region, orient);
            }
        }
        Ok(plan)
    }

    /// Snapshot the Control media's tone inputs for the export's per-frame
    /// Share-clip window: its source, temporal sync/frame, plus the clip
    /// percentile and region that reproduce `own_tone_bounds`. `None` only when
    /// there are no panes.
    fn export_control_snapshot(&self) -> Option<ControlSnapshot> {
        if self.panes.is_empty() {
            return None;
        }
        let c = self.control.min(self.panes.len() - 1);
        let p = &self.panes[c];
        // Both inputs come from the same helpers the live render uses, so the
        // per-frame Share-clip window the export recomputes is the one the panes
        // show — no second statement of the clip rule or the region precedence.
        let clip = crate::tone::stretch(self.visual(c).contrast, &self.visual(c).tone);
        let region = self.tone_region(c);
        let (count, sync) = self.export_timeline(c);
        let orient = (
            self.rotation_of(c).to_radians(),
            self.flip_of(c),
            self.dai_rotation_track(c),
        );
        Some((
            self.export_source(c),
            count,
            sync,
            p.frame,
            clip,
            region,
            orient,
        ))
    }

    /// Format an export produces, decided by the output file's extension
    /// (defaulting to MP4 when none is given).
    pub(super) fn export_format(&self) -> ExportFormat {
        match self.export_ext().as_deref() {
            Some("png") | Some("jpg") | Some("jpeg") => ExportFormat::Image,
            Some("tif") | Some("tiff") => ExportFormat::Tiff,
            _ => ExportFormat::Video,
        }
    }

    /// The output name's extension, lower case (`None` for a bare name).
    fn export_ext(&self) -> Option<String> {
        Path::new(self.export.name.trim())
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
    }

    /// The file the export writes: the typed name with its format resolved and
    /// made absolute, or the reason it can't be used.
    pub(super) fn export_path(&self) -> Result<PathBuf, String> {
        let name = self.export.name.trim();
        if name.is_empty() {
            return Err(t!("export.err_no_name").into_owned());
        }
        // Resolve the output format from the extension. A bare name defaults to
        // MP4; a recognised extension is kept; anything else (e.g. a stray "." in
        // the name like "clip.v2") is rejected rather than handed to ffmpeg with
        // an unusable output name.
        let name = match Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
        {
            None => format!("{name}.mp4"),
            Some(ext)
                if matches!(
                    ext.as_str(),
                    "mp4" | "png" | "jpg" | "jpeg" | "tif" | "tiff"
                ) =>
            {
                name.to_string()
            }
            Some(ext) => {
                return Err(format!(
                    "Unsupported extension '.{ext}' — use .mp4, .tif, .png or .jpg \
                     (or no extension for MP4)"
                ));
            }
        };
        // Resolve to an absolute path against the current working directory so
        // the file lands somewhere predictable (when cim is launched from a
        // desktop/app launcher the CWD may be `/` or $HOME, not where the user
        // expects) and the status message shows the full destination. An
        // absolute name the user typed is kept unchanged.
        let mut path = PathBuf::from(&name);
        if path.is_relative() {
            if let Ok(cwd) = std::env::current_dir() {
                path = cwd.join(&path);
            }
        }
        Ok(path)
    }

    pub(super) fn start_export(&mut self, ctx: &egui::Context) {
        self.export.ok = false;
        let path = match self.export_path() {
            Ok(path) => path,
            Err(e) => {
                self.export.status = e;
                return;
            }
        };
        if self.export_format() == ExportFormat::Image {
            self.export_still_image(ctx, path);
            return;
        }
        let mut plan = match self.build_export_plan(ctx) {
            Ok(p) => p,
            Err(e) => {
                self.export.status = e;
                return;
            }
        };
        let wide = self.export_format() == ExportFormat::Tiff && self.export_wide();
        plan.set_wide(wide);
        let (w, h, total) = (plan.out_w, plan.out_h, plan.total);
        let enc: Result<Box<dyn export::FrameSink>, String> = match self.export_format() {
            ExportFormat::Tiff => TiffWriter::start(&path, w, h, total).map(|e| Box::new(e) as _),
            _ => Encoder::start(&path, w, h, self.config.export.fps, self.config.export.crf)
                .map(|e| Box::new(e) as _),
        };
        let enc = match enc {
            Ok(enc) => enc,
            Err(e) => {
                self.export.status = e;
                return;
            }
        };
        // Compose + encode on a worker thread so the UI stays responsive; the
        // plan is a self-contained snapshot, so live edits don't affect it.
        let progress = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (pc, cc) = (progress.clone(), cancel.clone());
        let handle = thread::spawn(move || run_export(enc, plan, wide, total, pc, cc));
        self.export.status = t!("export.running", n = total).into_owned();
        self.export.run = Some(ExportRun {
            handle: Some(handle),
            progress,
            cancel,
            total,
            path: path.display().to_string(),
        });
    }

    /// Export a single composited still (PNG/JPEG) — the same layout, region,
    /// tone and overlays as the MP4 path, but one frame (the one on screen) and
    /// no ffmpeg. Fast enough to run inline on the UI thread.
    fn export_still_image(&mut self, ctx: &egui::Context, path: PathBuf) {
        let mut plan = match self.build_export_plan(ctx) {
            Ok(p) => p,
            Err(e) => {
                self.export.status = e;
                return;
            }
        };
        // A still shows exactly the current timeline frame, not a range.
        plan.start = self.shared_frame.min(self.timeline_len().saturating_sub(1));
        plan.total = 1;
        let (w, h) = (plan.out_w, plan.out_h);
        let rgba = plan.compose(0);
        // Cut the background off: crop to the actual image content.
        let Some((cw, ch, cropped)) = export::crop_to_content(&rgba, w, h) else {
            self.export.status = t!("export.err_all_background").into_owned();
            return;
        };
        let opts = export::StillOptions {
            jpeg_quality: self.config.export.jpeg_quality,
            png_transparent: self.config.export.png_transparent,
        };
        self.export.status = match export::save_image(&path, cw, ch, &cropped, opts) {
            Ok(()) => {
                self.export.ok = true;
                t!("export.done_image", w = cw, h = ch, path = path.display()).into_owned()
            }
            Err(e) => t!("export.failed", err = e).into_owned(),
        };
    }

    /// Poll the export worker from `update`: relay a cancel request and, once the
    /// thread has finished, join it for the outcome and report it. The heavy
    /// compose/encode work runs on the worker, not here.
    pub(super) fn export_tick(&mut self) {
        let Some(run) = self.export.run.as_mut() else {
            return;
        };
        if self.export.cancel {
            self.export.cancel = false;
            run.cancel.store(true, Ordering::Relaxed);
            self.export.status = t!("export.cancelling").into_owned();
        }
        // Still encoding? leave the run in place and poll again next update.
        if !run.handle.as_ref().is_some_and(|h| h.is_finished()) {
            return;
        }
        let outcome = run
            .handle
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| ExportOutcome::Failed(t!("export.err_panicked").into_owned()));
        let path = std::mem::take(&mut run.path);
        self.export.run = None;
        self.export.ok = matches!(outcome, ExportOutcome::Done(_));
        self.export.status = match outcome {
            ExportOutcome::Done(n) => t!("export.done_video", n = n, path = path).into_owned(),
            ExportOutcome::Cancelled => t!("export.cancelled").into_owned(),
            ExportOutcome::Failed(e) => e,
        };
    }

    /// `(frames written, total)` of the running export, if one is.
    pub(super) fn export_progress(&self) -> Option<(usize, usize)> {
        self.export
            .run
            .as_ref()
            .map(|r| (r.progress.load(Ordering::Relaxed), r.total))
    }

    /// Apply a command line's export settings (`--export-*`, the label flags),
    /// at launch or from **Import settings**. Only the flags present change
    /// anything, like the view flags in `apply_view_state`.
    pub(super) fn apply_export_args(&mut self, a: &cli::ExportArgs) {
        if let Some(m) = a.mode {
            self.export.mode = mode_of(m);
            self.export.primed = true;
        }
        if let Some(r) = a.region {
            self.export.region =
                r.map(|[x, y, w, h]| Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h)));
            self.export.edit = RegionEdit::default();
        }
        if let Some(local) = a.local {
            self.export.local = local;
        }
        if let Some(range) = a.range {
            self.export.range = range.map(|(s, e)| (s, e.max(s)));
        }
        if let Some(h) = a.height {
            self.export.out_height = h.clamp(*OUT_HEIGHT.start(), *OUT_HEIGHT.end());
        }
        if let Some(out) = &a.output {
            self.export.name = out.clone();
            self.export.primed = true;
        }
        let e = &mut self.config.export;
        if let Some(fps) = a.fps {
            e.fps = fps.clamp(*EXPORT_FPS.start(), *EXPORT_FPS.end());
        }
        if let Some(crf) = a.crf {
            e.crf = crf.min(51);
        }
        if let Some(q) = a.jpeg_quality {
            e.jpeg_quality = q.clamp(1, 100);
        }
        if let Some(on) = a.png_transparent {
            e.png_transparent = on;
        }
        if let Some(on) = a.labels {
            e.labels_on = on;
        }
        let st = &mut e.label_style;
        if let Some(size) = a.label_size {
            st.size_px = size.clamp(LabelStyle::MIN_SIZE, LabelStyle::MAX_SIZE);
        }
        if let Some([r, g, b, al]) = a.label_color {
            st.color = Color32::from_rgba_premultiplied(r, g, b, al);
        }
        if let Some(bg) = a.label_bg {
            st.background = bg;
        }
        if let Some([r, g, b, al]) = a.label_bg_color {
            st.bg_color = Color32::from_rgba_premultiplied(r, g, b, al);
        }
        if let Some(anchor) = a.label_anchor {
            st.anchor = anchor;
        }
        if let Some(m) = a.label_margin {
            st.margin = m.max(0.0);
        }
        if let Some(n) = a.parents {
            self.config.header_parents = n;
        }
        // `--open`: show the panel now, already holding the command's layout
        // and file (so nothing for `toggle_export` to default).
        if a.open {
            self.export.show = true;
            self.export.primed = false;
        }
    }

    /// The `cim … --export OUT` command that writes this export without opening
    /// cim (`headless`): the view command at full precision, plus every export
    /// setting and the image area the view is relative to (`--canvas`). Every
    /// setting is spelled out — not just the non-default ones — since the
    /// machine replaying it may have a different saved configuration.
    pub(super) fn export_command(&self) -> Result<String, String> {
        let path = self.export_path()?;
        let mut parts = self.view_command_parts(true, &CmdStart::default());
        let mode = |m: Mode| match m {
            Mode::Grid => "grid",
            Mode::Single => "single",
            Mode::Ab => "ab",
        };
        parts.push(format!("--parents {}", self.config.header_parents));
        parts.push(format!("--export-layout {}", mode(self.export.mode)));
        parts.push(match self.export.region {
            Some(r) => format!(
                "--export-region {},{},{},{}",
                r.min.x,
                r.min.y,
                r.width(),
                r.height()
            ),
            None => "--export-region full".into(),
        });
        parts.push(format!(
            "--export-lut {}",
            if self.export.local { "local" } else { "global" }
        ));
        parts.push(match self.export.range {
            Some((s, e)) => format!("--export-frames {s},{e}"),
            None => "--export-frames all".into(),
        });
        parts.push(format!("--export-height {}", self.export.out_height));
        let e = &self.config.export;
        parts.push(format!("--fps {}", e.fps));
        parts.push(format!("--crf {}", e.crf));
        parts.push(format!("--jpeg-quality {}", e.jpeg_quality));
        parts.push(format!(
            "--png-bg {}",
            if e.png_transparent {
                "transparent"
            } else {
                "black"
            }
        ));
        parts.push(format!("--labels {}", u8::from(e.labels_on)));
        let st = &e.label_style;
        parts.push(format!("--label-size {}", st.size_px));
        parts.push(format!(
            "--label-color {}",
            cli::rgba_arg(st.color.to_array())
        ));
        parts.push(format!("--label-bg {}", u8::from(st.background)));
        parts.push(format!(
            "--label-bg-color {}",
            cli::rgba_arg(st.bg_color.to_array())
        ));
        parts.push(format!("--label-anchor {}", st.anchor.token()));
        parts.push(format!("--label-margin {}", st.margin));
        // What the replay lays the view out in: a Single or A/B export's
        // own area — the first cell, with panels in the view — or the grid's.
        let a = match self.export.mode {
            Mode::Grid => self.last_area,
            Mode::Single | Mode::Ab => self.single_area(),
        };
        parts.push(format!(
            "--canvas {},{},{}",
            a.width(),
            a.height(),
            self.ppp
        ));
        parts.push(format!(
            "--export {}",
            lifecycle::quote_arg(&path.display().to_string())
        ));
        Ok(parts.join(" "))
    }

    /// Copy [`Self::export_command`] to the clipboard (the **Command** button).
    fn copy_export_command(&mut self, ctx: &egui::Context) {
        self.export.status = match self.export_command() {
            Ok(cmd) => {
                ctx.copy_text(cmd);
                t!("export.command_copied").into_owned()
            }
            Err(e) => e,
        };
    }

    /// **Import settings**: read a command copied from **Command** off the
    /// clipboard and apply its view and export settings to the open media.
    fn import_export_command(&mut self) {
        let text = match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) => text,
            Err(e) => {
                self.export.status = t!("export.import_no_clipboard", err = e).into_owned();
                return;
            }
        };
        let Some((view, inputs)) = cli::parse_command(&text) else {
            self.export.status = t!("export.import_not_command").into_owned();
            return;
        };
        // Importing only fills the panel (the file name is the command's): the
        // export still runs from its button.
        self.apply_view_state(view);
        self.export.primed = false;
        self.export.status = if inputs != self.panes.len() {
            t!(
                "export.import_mismatch",
                cmd = inputs,
                open = self.panes.len()
            )
            .into_owned()
        } else {
            t!("export.imported").into_owned()
        };
    }

    /// The "Add names" section: one text field per exported media, the shared
    /// style controls, and the preview. Drawn under the export grid when the
    /// toggle is on.
    fn draw_label_options(&mut self, ui: &mut egui::Ui) {
        // Only the media that actually end up in the output, in output order.
        let participants = self.export_participants();
        let rows: Vec<(usize, u64)> = participants
            .iter()
            .map(|&i| (i, self.panes[i].id))
            .collect();

        // At most `LABEL_ROWS` fields show at once; past that the list scrolls, so
        // many media can't push the style controls and the Export button off the
        // bottom of the window. A solid (not floating) bar takes its own width
        // rather than covering the index numbers.
        const LABEL_ROWS: f32 = 6.0;
        let row_h = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body) + 4.0)
            + ui.spacing().item_spacing.y;
        ui.scope(|ui| {
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .id_salt("exp_labels")
                .max_height(row_h * LABEL_ROWS - ui.spacing().item_spacing.y)
                .show(ui, |ui| {
                    for &(idx, id) in &rows {
                        ui.horizontal(|ui| {
                            // The field *is* the pane's name: an edit renames the
                            // media as a header rename does. While focused it edits
                            // its own buffer, so clearing the text on the way to
                            // a new name doesn't snap back to the default.
                            let edit_id = Id::unique(("exp_label", id));
                            let focused = ui.memory(|m| m.has_focus(edit_id));
                            let mut text = focused
                                .then(|| ui.data(|d| d.get_temp::<String>(edit_id)))
                                .flatten()
                                .unwrap_or_else(|| self.label_text(idx));
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut text)
                                    .id(edit_id)
                                    .desired_width(200.0),
                            );
                            if resp.changed() {
                                self.rename_from_label(idx, &text);
                            }
                            if resp.has_focus() {
                                ui.data_mut(|d| d.insert_temp(edit_id, text));
                            }
                            ui.label(egui::RichText::new((idx + 1).to_string()).weak().small());
                        });
                    }
                });
        });
        if rows.is_empty() {
            ui.label(egui::RichText::new(t!("export.labels_no_media")).weak());
        }

        ui.add_space(4.0);
        let st = &mut self.config.export.label_style;
        ui.horizontal(|ui| {
            ui.label(t!("export.label_text"));
            ui.color_edit_button_srgba(&mut st.color);
            ui.add(
                egui::DragValue::new(&mut st.size_px)
                    .range(LabelStyle::MIN_SIZE..=LabelStyle::MAX_SIZE)
                    .suffix(" px"),
            )
            .on_hover_text(t!("export.label_size_hover"));
            ui.separator();
            ui.checkbox(&mut st.background, t!("export.label_background"));
            ui.add_enabled_ui(st.background, |ui| {
                ui.color_edit_button_srgba(&mut st.bg_color);
            });
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(t!("export.label_position"));
            // A 3×3 block of squares mirroring where the label sits in
            // each media's cell.
            ui.vertical(|ui| {
                for row in 0..3 {
                    ui.horizontal(|ui| {
                        for col in 0..3 {
                            let a = LabelAnchor::ALL[row * 3 + col];
                            let sel = st.anchor == a;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(22.0, 16.0), Sense::click());
                            // The cells carry no text, so each needs a fill of
                            // its own — otherwise the unselected positions are
                            // invisible and the grid can't be read.
                            let fill = if sel {
                                ui.visuals().selection.bg_fill
                            } else if resp.hovered() {
                                Color32::from_gray(110)
                            } else {
                                Color32::from_gray(70)
                            };
                            ui.painter().rect_filled(rect, 0.0, fill);
                            if resp.on_hover_text(anchor_name(a)).clicked() {
                                st.anchor = a;
                            }
                        }
                    });
                }
            });
            ui.add(
                egui::DragValue::new(&mut st.margin)
                    .range(0.0..=200.0)
                    .prefix(format!("{} ", t!("export.label_margin")))
                    .suffix(" px"),
            );
        });
    }

    /// The panel's right column: a **Preview** header with the media picker,
    /// then a small mock of that media's exported cell — its own image, turned
    /// by the pane's rotation as the export turns it, with the label (when
    /// **Add names** is on) drawn using the same anchor / margin / padding maths
    /// as `ExportPlan::draw_labels`, scaled to the preview. Not a re-run of the
    /// compositor — just enough to see what lands where and how it reads.
    /// The preview's window: docked to the Export panel's right edge (its left,
    /// when there's no room on the right), top-aligned with it, and framed with
    /// no margin so the image runs to its edges.
    fn draw_export_preview_window(&mut self, ctx: &egui::Context, panel: Rect) {
        let kind = PanelKind::ExportPreview;
        self.show_side_panel(ctx, kind, panel, PREVIEW_W, |this, ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            this.draw_export_preview(ui);
        });
    }

    fn draw_export_preview(&mut self, ui: &mut egui::Ui) {
        let header = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(6, 4));
        // Only the media that actually end up in the output, in output order.
        let rows: Vec<(usize, u64)> = self
            .export_participants()
            .into_iter()
            .map(|i| (i, self.panes[i].id))
            .collect();
        // Which media to preview (defaults to the first exported one).
        let mut idx = rows
            .iter()
            .find(|(_, id)| Some(*id) == self.export.label_preview)
            .map(|(i, _)| *i)
            .or(rows.first().map(|r| r.0));
        let title = |this: &Self, ui: &mut egui::Ui| {
            ui.strong(t!("export.preview"));
            if let (Some(cur), true) = (idx, rows.len() > 1) {
                ui.add_space(4.0);
                egui::ComboBox::from_id_salt("exp_label_preview")
                    .selected_text(ellipsize(&this.pane_name(cur), 24))
                    .show_ui(ui, |ui| {
                        for &(i, _) in &rows {
                            if ui
                                .selectable_label(i == cur, ellipsize(&this.label_text(i), 30))
                                .clicked()
                            {
                                idx = Some(i);
                            }
                        }
                    });
            }
        };
        self.side_header(ui, PanelKind::ExportPreview, title, None);
        let Some(idx) = idx else {
            header.show(ui, |ui| {
                ui.label(egui::RichText::new(t!("export.labels_no_media")).weak())
            });
            return;
        };
        self.export.label_preview = Some(self.panes[idx].id);

        // Preview box, in the exported cell's aspect so the placement is honest.
        // With a crop selected it mirrors the region: the box takes the crop's
        // aspect and only the cropped sub-rect of the texture is shown (UVs), so
        // the preview matches what actually gets exported.
        let region = self.export_canvas();
        let (_, out_h) = export::out_dims(region, self.export.out_height);
        let Some(g) = self.preview_geom(idx) else {
            return;
        };

        // The box *is* the pane's label rect, so the anchor maths below is the
        // compositor's, unscaled.
        let aspect = (g.label.width() / g.label.height().max(1e-6)).clamp(0.1, 10.0);
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, w / aspect), Sense::hover());
        let painter = ui.painter_at(rect);
        // Composition space → the preview box.
        let k = Vec2::new(
            rect.width() / g.label.width().max(1e-6),
            rect.height() / g.label.height().max(1e-6),
        );
        let to_prev = |p: Pos2| rect.min + (p - g.label.min) * k;
        let dest = Rect::from_min_max(to_prev(g.image.min), to_prev(g.image.max));
        let dsz = self.disp_size(idx);
        // Image space → the preview: `g.uv` (the image rect shown) fills `dest`.
        let img_to_prev = img_to_preview(g.uv, dest);
        let whole = Rect::from_min_max(
            img_to_prev(Pos2::ZERO),
            img_to_prev(Pos2::new(dsz[0] as f32, dsz[1] as f32)),
        );
        // The export flips and turns each pane about its image centre
        // (`ExportPane`'s `unrotate`: flip, user angle + DAI), so the preview does too — the whole image
        // drawn turned about that centre and clipped to the cell, which is what
        // sampling the turned image through the cell gives.
        let orient = self.pane_orient(idx);
        let pivot = whole.center();
        // Any part of the cell the image doesn't reach is background in the
        // output too (a turned image's corners, the A/B case) — black, which is
        // also how an MP4 shows it. Unturned, the image covers the whole box.
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        match self.pane_texture(idx) {
            Some(tex) => {
                paint_rotated_about(&painter, tex, whole, orient, pivot);
                // Under adaptive rendering the pane texture above is the
                // `BASE_MAX`-capped base, so on its own the preview turned
                // pixelated the moment the mode engaged — at a perfectly
                // ordinary zoom, and for an export that is not pixelated at all
                // (export renders whole-image, see `ExportPane::render`). Lay the
                // sharp viewport region over it exactly as the canvas does. The
                // previewed rect is the pane's visible content, which is what the
                // region is sized to cover, so this is normally the whole box.
                if let Some((tex, img)) = self.region_of(idx) {
                    let r = Rect::from_min_max(img_to_prev(img.min), img_to_prev(img.max));
                    paint_rotated_about(&painter, tex, r, orient, pivot);
                }
            }
            // A Surface: its drawing, mapped from the cell the export draws
            // it into (clipped to the box, as the A/B half clips it).
            None if self.blank(idx) => {}
            None if self.is_surface(idx) => {
                let (cell, shift) = self.surface_export_cell(idx);
                let to = egui::emath::TSTransform::new(
                    rect.min.to_vec2() - (g.label.min.to_vec2() - shift) * k.x,
                    k.x,
                );
                let mut shapes = self.surface_preview_shapes(&painter, idx, cell);
                for s in &mut shapes {
                    s.transform(to);
                }
                painter.extend(shapes);
            }
            // No committed texture yet (still decoding): a flat plate still shows
            // where the label lands.
            None => {
                painter.rect_filled(dest, 0.0, Color32::from_gray(60));
            }
        };
        // The layers, as the export burns them in: drawn in the cell's
        // composition units (`ExportPlan::draw_layers` rasterises those at the
        // output's pixels per unit) — so outlines and tags keep their size
        // relative to the image — through the same turn as the image, then
        // scaled into the box, as a Surface's drawing is.
        if !self.is_surface(idx) && !self.panes[idx].layers.is_empty() && !self.blank(idx) {
            let to_comp = |x: f32, y: f32| {
                let q = orient.apply(img_to_prev(Pos2::new(x, y)), pivot);
                g.label.min + (q - rect.min) / k.x
            };
            let mut shapes = self.plugin_layer_shapes(idx, &to_comp, g.label);
            shapes.extend(
                self.pane_layer_shapes(&painter, idx, &to_comp, g.label, None)
                    .0,
            );
            let to = egui::emath::TSTransform::new(
                rect.min.to_vec2() - g.label.min.to_vec2() * k.x,
                k.x,
            );
            for s in &mut shapes {
                s.transform(to);
            }
            painter.extend(shapes);
        }

        if !self.config.export.labels_on {
            return;
        }
        // Same geometry as the export, scaled by the preview's share of the
        // output height, so the label keeps its true relative size.
        let st = self.config.export.label_style;
        // Preview points per **output pixel** — the unit `size_px`, `margin` and
        // `bg_pad` are in. The label rect is a fraction of the composition, so
        // this goes through it: preview-per-composition × composition-per-output.
        let scale =
            rect.height() / g.label.height().max(1e-6) * region.height() / out_h.max(1) as f32;
        let font = FontId::proportional((st.size_px * scale).max(4.0));
        let text = self.label_text(idx);
        let galley = painter.layout_no_wrap(text, font, st.color);
        let pad = if st.background {
            st.bg_pad() * scale
        } else {
            0.0
        };
        let margin = st.margin * scale;
        let (bw, bh) = (galley.size().x + 2.0 * pad, galley.size().y + 2.0 * pad);
        let (fx, fy) = st.anchor.fractions();
        let free = Vec2::new(
            (rect.width() - bw - 2.0 * margin).max(0.0),
            (rect.height() - bh - 2.0 * margin).max(0.0),
        );
        let box_min = rect.min + Vec2::new(margin + free.x * fx, margin + free.y * fy);
        if st.background {
            painter.rect_filled(
                Rect::from_min_size(box_min, Vec2::new(bw, bh)),
                0.0,
                st.bg_color,
            );
        }
        painter.galley(box_min + Vec2::splat(pad), galley, st.color);
    }

    pub(super) fn draw_export(&mut self, ctx: &egui::Context) {
        // While a crop is being chosen the panel steps aside so the whole image
        // is reachable; it comes back once the drag lands, or on Escape, which
        // abandons the selection (the canvas shows how, `region_overlay`).
        if self.export.selecting {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.cancel_region_select();
            }
            return;
        }
        let mut open = self.export.show;
        let running = self.export.run.is_some();
        let region = self.export_canvas();
        let (out_w, out_h) = export::out_dims(region, self.export.out_height);
        let tl = self.timeline_len().max(1);
        let (start, end) = self.export_frames();
        let total = end - start + 1;

        let mut dock = self
            .dock(ctx, PanelKind::Export, t!("export.title"))
            .auto_sized();
        let shown = egui::Window::new(t!("export.title"))
            .id(Id::unique(EXPORT_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 560.0))
            // Sized to its content both ways: a row that appears (the frame
            // range's slider) widens it, and it shrinks back when the row goes.
            // A resizable — or merely non-resizable — window only ever grows:
            // egui keeps the largest width it had and spans the title bar over
            // it. Nothing inside may fill the available width (it is
            // unbounded here): `fit_separator`, capped labels.
            .auto_sized()
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                if ui
                    .add_enabled(!running, egui::Button::new(t!("export.import")))
                    .on_hover_text(t!("export.import_hover"))
                    .clicked()
                {
                    self.import_export_command();
                }
                fit_separator(ui);
                ui.add_enabled_ui(!running, |ui| {
                    egui::Grid::new("export_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(t!("export.layout"));
                            egui::ComboBox::from_id_salt("exp_layout")
                                .selected_text(match self.export.mode {
                                    Mode::Grid => t!("export.layout_grid"),
                                    Mode::Single => t!("toolbar.single"),
                                    Mode::Ab => t!("export.layout_ab"),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.export.mode,
                                        Mode::Grid,
                                        t!("export.layout_grid"),
                                    );
                                    ui.selectable_value(
                                        &mut self.export.mode,
                                        Mode::Single,
                                        t!("toolbar.single"),
                                    );
                                    ui.selectable_value(
                                        &mut self.export.mode,
                                        Mode::Ab,
                                        t!("export.layout_ab"),
                                    );
                                });
                            ui.end_row();

                            ui.label(t!("export.region"));
                            ui.horizontal(|ui| {
                                if ui
                                    .button(t!("export.select"))
                                    .on_hover_text(t!("export.select_hover"))
                                    .clicked()
                                {
                                    // Pick the crop on one image: force Single
                                    // view for the drag, restore after.
                                    if self.mode != Mode::Single {
                                        self.export.pre_select_mode = Some(self.mode);
                                        self.mode = Mode::Single;
                                    }
                                    self.export.selecting = true;
                                }
                                let has = self.export.region.is_some();
                                if ui
                                    .add_enabled(has, egui::Button::new(t!("export.full_view")))
                                    .clicked()
                                {
                                    self.export.region = None;
                                }
                                match self.export.region {
                                    Some(r) => ui.label(format!(
                                        "{}×{} px",
                                        r.width().round() as u32,
                                        r.height().round() as u32
                                    )),
                                    None => ui.label(t!("export.region_full")),
                                };
                            });
                            ui.end_row();

                            ui.label(t!("export.frames"));
                            ui.horizontal(|ui| {
                                let mut all = self.export.range.is_none();
                                if ui.checkbox(&mut all, t!("export.frames_all")).changed() {
                                    self.export.range = if all { None } else { Some((0, tl - 1)) };
                                }
                                if let Some((s, e)) = self.export.range {
                                    // 0-based inclusive (matches the transport bar).
                                    // Start and end on one rail, each also
                                    // typeable / draggable in its box. The bound
                                    // admits an end beyond the discovered
                                    // timeline rather than clamping it there: a
                                    // range given on the command line (or kept
                                    // while frames load) must survive being shown,
                                    // and `export_frames` clamps at export time.
                                    let (mut s0, mut e0) = (s, e);
                                    ui.add(egui::RangeSlider::new(
                                        &mut s0,
                                        &mut e0,
                                        0..=(tl - 1).max(e),
                                    ));
                                    self.export.range = Some((s0, e0));
                                }
                                // Adopt the current playback loop window as is:
                                // both are inclusive, so a loop [20, 40] exports
                                // frames 20 through 40, the frames it plays.
                                let (llo, lhi) = self.loop_bounds(tl);
                                if ui
                                    .add_enabled(
                                        self.playback.loop_range.is_some(),
                                        egui::Button::new(t!("export.use_loop")),
                                    )
                                    .on_hover_text(t!("export.use_loop_hover"))
                                    .clicked()
                                {
                                    self.export.range = Some((llo, lhi));
                                }
                            });
                            ui.end_row();

                            ui.label(t!("export.out_height"));
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.export.out_height)
                                        .range(OUT_HEIGHT),
                                );
                                if ui.button(t!("export.out_height_view")).clicked() {
                                    self.export.out_height = (region.height().round() as u32)
                                        .clamp(*OUT_HEIGHT.start(), *OUT_HEIGHT.end());
                                }
                                ui.monospace(format!("→ {out_w}×{out_h}"));
                            });
                            ui.end_row();

                            // Only what the chosen format has: an MP4's
                            // compression and rate, a JPEG's quality, a PNG's
                            // background. A TIFF is uncompressed and has no rate.
                            match self.export_format() {
                                ExportFormat::Video => {
                                    ui.label(t!("export.compression"));
                                    ui.add(
                                        egui::Slider::new(&mut self.config.export.crf, 0..=51)
                                            .text("CRF")
                                            .custom_formatter(|n, _| format!("{n:.0}")),
                                    );
                                    ui.end_row();

                                    ui.label("FPS");
                                    ui.add(
                                        egui::DragValue::new(&mut self.config.export.fps)
                                            .range(EXPORT_FPS),
                                    );
                                    ui.end_row();
                                }
                                ExportFormat::Tiff => {}
                                ExportFormat::Image
                                    if self.export_ext().as_deref() == Some("png") =>
                                {
                                    ui.label(t!("export.png_background"));
                                    ui.horizontal(|ui| {
                                        let bg = &mut self.config.export.png_transparent;
                                        ui.selectable_value(bg, true, t!("export.png_transparent"));
                                        ui.selectable_value(bg, false, t!("export.png_black"));
                                    })
                                    .response
                                    .on_hover_text(t!("export.png_background_hover"));
                                    ui.end_row();
                                }
                                ExportFormat::Image => {
                                    ui.label(t!("export.jpeg_quality"));
                                    ui.add(egui::Slider::new(
                                        &mut self.config.export.jpeg_quality,
                                        1..=100,
                                    ))
                                    .on_hover_text(t!("export.jpeg_quality_hover"));
                                    ui.end_row();
                                }
                            }

                            ui.label(t!("export.add_labels"));
                            ui.checkbox(&mut self.config.export.labels_on, "")
                                .on_hover_text(t!("export.add_labels_hover"));
                            ui.end_row();
                        });
                    if self.config.export.labels_on {
                        self.draw_label_options(ui);
                    }
                });

                // Sequence lengths are discovered lazily, so warn when the chosen
                // range isn't fully discovered yet — but not when it already is
                // (e.g. a loop sub-range whose frames are all known).
                if self.export_range_incomplete() {
                    ui.scope(|ui| {
                        // Keep the warning (text + button) from stretching the
                        // window wider than the preview: cap it and let the label
                        // wrap onto as many lines as it needs.
                        ui.set_max_width(300.0);
                        ui.colored_label(
                            Color32::from_rgb(240, 200, 120),
                            t!("export.warn_incomplete"),
                        );
                        if self.decoding_all {
                            if ui.button(t!("frame_bar.stop")).clicked() {
                                self.stop_load();
                            }
                        } else if ui
                            .button(t!("export.load_frames"))
                            .on_hover_text(t!("export.load_frames_hover"))
                            .clicked()
                        {
                            self.load_offsets();
                        }
                    });
                }

                let is_image = self.export_format() == ExportFormat::Image;
                if is_image {
                    ui.label(t!("export.summary_image"));
                } else {
                    ui.label(t!(
                        "export.summary_video",
                        n = total,
                        secs = format!("{:.1}", total as f32 / self.config.export.fps.max(1.0))
                    ));
                }

                ui.horizontal(|ui| {
                    ui.label(t!("export.save_as"));
                    ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut self.export.name).desired_width(180.0),
                    )
                    .on_hover_text(t!("export.save_as_hover"));
                });
                ui.label(
                    egui::RichText::new(
                        std::env::current_dir()
                            .unwrap_or_default()
                            .display()
                            .to_string(),
                    )
                    .weak()
                    .small(),
                );

                fit_separator(ui);
                if let Some(run) = &self.export.run {
                    let done = run.progress.load(Ordering::Relaxed);
                    ui.add(
                        egui::ProgressBar::new(done as f32 / run.total.max(1) as f32)
                            .desired_width(PROGRESS_W)
                            .text(format!("{}/{}", done, run.total)),
                    );
                    if ui.button(t!("compute.cancel")).clicked() {
                        self.export.cancel = true;
                    }
                } else {
                    let ready = !self.export.name.trim().is_empty();
                    let label = match self.export_format() {
                        ExportFormat::Image => t!("export.run_image"),
                        ExportFormat::Tiff => t!("export.run_tiff"),
                        ExportFormat::Video => t!("export.run_video"),
                    };
                    ui.horizontal(|ui| {
                        if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                            self.start_export(ctx);
                        }
                        if ui
                            .add_enabled(ready, egui::Button::new(t!("export.command")))
                            .on_hover_text(t!("export.command_hover"))
                            .clicked()
                        {
                            self.copy_export_command(ctx);
                        }
                    });
                }

                if !self.export.status.is_empty() {
                    // Wrapped, or a long message would set the window's width.
                    ui.scope(|ui| {
                        ui.set_max_width(PROGRESS_W);
                        ui.label(&self.export.status);
                    });
                }
            });
        // The preview docks beside the panel — its own window, so it is exactly
        // the size of what it shows. Not while the panel is collapsed.
        if let Some(r) = shown.filter(|r| r.inner.is_some()) {
            self.draw_export_preview_window(ctx, r.response.rect);
        }
        // Closing via the window's ✕ (rather than the toolbar toggle) must still
        // tear down an in-progress region selection, or it stays stuck on.
        self.apply_dock(dock);
        if self.export.show && !open {
            self.cancel_region_select();
        }
        self.export.show = open;
    }
}

/// The app's layout for a command line's.
fn mode_of(m: cli::ViewMode) -> Mode {
    match m {
        cli::ViewMode::Grid => Mode::Grid,
        cli::ViewMode::Single => Mode::Single,
        cli::ViewMode::Ab => Mode::Ab,
    }
}

/// `name` with the extension of the default format: `.mp4` for a `video`, else
/// `.png` — unless it already names a format of that kind (a `.jpg` still stays a
/// `.jpg`). An extension that isn't an export format is part of the stem
/// (`clip.v2` → `clip.v2.mp4`); a blank name falls back to `comparison`.
fn name_for_format(name: &str, video: bool) -> String {
    let name = name.trim();
    let path = Path::new(name);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let (is_video, is_image) = match ext.as_deref() {
        Some("mp4") => (true, false),
        Some("png" | "jpg" | "jpeg") => (false, true),
        // A TIFF holds either: one page for a still, a stack for a sequence.
        Some("tif" | "tiff") => (true, true),
        _ => (false, false),
    };
    if (video && is_video) || (!video && is_image) {
        return name.to_owned();
    }
    let stem = if is_video || is_image {
        path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
    } else {
        name
    };
    let stem = if stem.is_empty() { "comparison" } else { stem };
    format!("{stem}.{}", if video { "mp4" } else { "png" })
}

/// Width of the export preview window (its height follows the exported cell).
const PREVIEW_W: f32 = 300.0;
/// The export progress bar's width, and the status line's wrap.
const PROGRESS_W: f32 = 300.0;
/// The Export window's id.
pub(super) const EXPORT_WINDOW: &str = "export_window";

/// The linear map from image space to the preview that puts the image rect
/// `shown` exactly on `dest`.
fn img_to_preview(shown: Rect, dest: Rect) -> impl Fn(Pos2) -> Pos2 {
    move |p| {
        Pos2::new(
            dest.min.x + (p.x - shown.min.x) / shown.width().max(1e-6) * dest.width(),
            dest.min.y + (p.y - shown.min.y) / shown.height().max(1e-6) * dest.height(),
        )
    }
}

#[cfg(test)]
mod tests {
    /// The export name follows the default format for what's exported, keeping
    /// the stem and any extension of the right kind.
    #[test]
    fn name_follows_the_exported_media() {
        use super::name_for_format as f;
        assert_eq!(f("comparison.mp4", false), "comparison.png");
        assert_eq!(f("comparison.png", true), "comparison.mp4");
        assert_eq!(f("shot.jpg", false), "shot.jpg");
        assert_eq!(f("shot.jpg", true), "shot.mp4");
        assert_eq!(f("clip", true), "clip.mp4");
        assert_eq!(f("clip.v2", false), "clip.v2.png");
        assert_eq!(f("  ", true), "comparison.mp4");
        // A TIFF suits both, so it is kept either way.
        assert_eq!(f("stack.tif", true), "stack.tif");
        assert_eq!(f("stack.TIFF", false), "stack.TIFF");
    }

    use super::*;

    #[test]
    fn default_labels_drop_the_file_extension() {
        assert_eq!(strip_extension("scan.tif"), "scan");
        assert_eq!(strip_extension("a.b.png"), "a.b");
        assert_eq!(strip_extension("tile.jp2 (1/8)"), "tile (1/8)");
        assert_eq!(strip_extension("img_%04u.tif,0,99"), "img_%04u,0,99");
        assert_eq!(strip_extension("no_extension"), "no_extension");
        assert_eq!(strip_extension(".hidden"), ".hidden");
        assert_eq!(strip_extension("v1.0 final"), "v1.0 final");
    }

    /// The label rasterizer really pulls glyph coverage out of egui's font
    /// atlas: non-empty ink, and a bitmap about the requested pixel height.
    #[test]
    fn rasterizes_text_from_the_font_atlas() {
        let ctx = egui::Context::default();
        // One frame so the fonts exist (they're built on the first pass).
        ctx.run_pass(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let lb = rasterize_label(&ctx, "Reference", 32.0).expect("no bitmap");
        assert!(lb.w > 0 && lb.h > 0);
        assert_eq!(lb.alpha.len(), lb.w * lb.h);
        let ink = lb.alpha.iter().filter(|&&a| a > 0).count();
        assert!(ink > 0, "rasterized label has no ink");
        // The glyph box is a line height tall — near the requested 32 px.
        assert!(
            (16..=64).contains(&lb.h),
            "unexpected label height {}",
            lb.h
        );
        // Blank text draws nothing at all.
        assert!(rasterize_label(&ctx, "   ", 32.0).is_none());
    }
}
