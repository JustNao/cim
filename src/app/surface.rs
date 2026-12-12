//! The **Surface** Compute pane's state and refresh (§9 "Surface"): the
//! source frame it shows (always the one the source pane shows — the whole
//! frame, its raw values), and the caches it is built from. The maths is
//! `crate::surface`; the drawing, HUD and camera input are
//! canvas/surface_ui.rs.
//!
//! Three cache levels, each rebuilt only when its own inputs move — so an
//! orbit never re-reads the frame and a frame change never re-reads the tone:
//! 1. the **grid** (one value per block) — source frame, grid factor, cell value;
//! 2. the **cells** (heights + base colours) — the grid, the source's tone
//!    curve / palette, centring and the extent heights normalise to;
//! 3. the **mesh** (projected and painted, in `SurfaceView::mesh`) — the cells,
//!    the camera, the look and the pane rect.
//!
//! Levels 1–2 are built off the UI thread (a `JobKey::Surface` job on the
//! Compute worker, one per pane at a time): `install_surface` takes what
//! landed and `drive_surfaces`, from `refresh_auto_compute`, asks for the
//! newest frame's — frames that came and went
//! meanwhile are skipped, and the last surface stays up until the next lands,
//! so input stays responsive while a sequence plays. Level 3 is built at draw
//! time, when the rect is known (row-parallel).

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::surface::{self as sf, SurfaceOpts};

use super::compute::{ComputeJob, JobKey};

use super::*;

/// The painted mesh and what produced it — reused across frames while its key
/// holds, and picked against for the probe and the cursor sync.
pub(super) struct MeshCache {
    pub(super) key: u64,
    pub(super) mesh: Arc<egui::Mesh>,
    pub(super) projected: sf::Projected,
    pub(super) proj: sf::Projector,
    /// The rect the surface was fitted into.
    pub(super) plot: Rect,
}

/// A Surface pane: its options (set from the HUD) and caches. Lives in every
/// `Compute` (boxed).
#[derive(Default)]
pub(super) struct SurfaceView {
    pub(super) opts: SurfaceOpts,
    grid: Option<(u64, Arc<sf::Grid>)>,
    pub(super) cells: Option<(u64, sf::Cells)>,
    /// The source frame the current grid was built from.
    pub(super) shown: Option<usize>,
    /// What is installed is not what the source shows now: its frame isn't
    /// in memory yet, or its build is on its way.
    stale: bool,
    pub(super) mesh: Option<MeshCache>,
    /// A drag fell back to a coarser mesh (a full one missed the frame
    /// budget); cleared on release, which restores the full grid.
    pub(super) coarse: bool,
    /// The operator instances and table the builds colour with when the
    /// source runs the operators ([`CellTone::Ops`]) — this pane's own, kept
    /// across frames (heavy to construct), used by one build at a time.
    ops: OpsState,
}

impl SurfaceView {
    /// The grid's geometry, once there is one.
    pub(super) fn geom(&self) -> Option<sf::Geom> {
        self.grid.as_ref().map(|(_, g)| g.geom)
    }

    /// The probe at fractional grid coordinate `(gx, gy)`: the source pixel it
    /// reports and the grid position its dot sits at (`Grid::probe` — under
    /// Max / Min, the extreme pixel of the nearest point).
    pub(super) fn probe(&self, gx: f32, gy: f32) -> Option<([usize; 2], [f32; 2])> {
        self.grid.as_ref().map(|(_, g)| g.probe(gx, gy))
    }

    /// Drop every cache (the source changed or closed).
    fn clear(&mut self) {
        self.grid = None;
        self.cells = None;
        self.mesh = None;
        self.shown = None;
        self.stale = false;
    }
}

/// Operator instances plus the LUT their 16-bit input is rendered through.
pub(super) type OpsState = Arc<std::sync::Mutex<(crate::imageproc::PaneOps, media::ToneLut)>>;

/// Where a Surface's cell colours come from — the source pane's look.
#[derive(Clone, Copy, Hash)]
pub(super) enum CellTone {
    /// Its tone curve (and palette).
    Curve(crate::curve::Curve),
    /// The 8-bit output of the operators it runs (LUT_ALPHA / Boost /
    /// Details), rendered from its tone curve as its 2D pane renders it: no
    /// curve describes a spatial operator's output, so it is read per pixel.
    Ops(crate::curve::Curve, crate::imageproc::Ops),
    /// An operator tone whose operators can't run (library missing, a frame
    /// they don't take): the default Linear clip, since the operator tone's own
    /// full-range window alone leaves most frames near black.
    DefaultClip,
}

/// How a Surface colours `frame` from a source whose tone is `contrast`,
/// curve `curve` and operators `ops` — shared by the live build and the export.
pub(super) fn cell_tone(
    contrast: ContrastMode,
    curve: crate::curve::Curve,
    ops: crate::imageproc::Ops,
    frame: &media::FrameData,
) -> CellTone {
    if crate::imageproc::ops_active(frame, ops) {
        CellTone::Ops(curve, ops)
    } else if contrast.is_operator() {
        CellTone::DefaultClip
    } else {
        CellTone::Curve(curve)
    }
}

/// Level 2, the cells of `grid` (built from `frame`) coloured as `tone` says:
/// [`sf::tone_cells`], with the colours of an operator source taken from its
/// rendered output (`sf::colors_from_display`). Runs off the UI thread (an
/// operator render is a whole-frame one), inside the CPU pool. `invert` is
/// the source's Invert toggle: every channel `255 − v` after the whole tone,
/// as its 2D pane draws it.
#[allow(clippy::too_many_arguments)] // the tone's pieces, as the job carries them
pub(super) fn surface_cells(
    grid: &sf::Grid,
    frame: &media::FrameData,
    tone: CellTone,
    palette: Option<&[[u8; 3]; 256]>,
    extent: (f32, f32),
    centred: bool,
    invert: bool,
    ops: &mut (crate::imageproc::PaneOps, media::ToneLut),
) -> sf::Cells {
    let mut cells = match tone {
        CellTone::Curve(curve) => sf::tone_cells(grid, curve, palette, extent, centred),
        CellTone::DefaultClip => {
            let pct = crate::settings::ClipOptions::default().percent;
            let (lo, hi) = crate::tone::frame_bounds(frame, crate::tone::Stretch::Clip(pct), None);
            sf::tone_cells(
                grid,
                crate::curve::Curve::linear(lo, hi),
                None,
                extent,
                centred,
            )
        }
        CellTone::Ops(curve, o) => {
            let mut cells = sf::tone_cells(grid, curve, None, extent, centred);
            let (pane_ops, lut) = ops;
            let mut rgba: Vec<u8> = Vec::new();
            let display = crate::imageproc::Display {
                curve,
                palette: None,
                ops: o,
                invert,
            };
            let whole = media::Region::whole(frame.size, 1);
            pane_ops.render_display(frame, display, whole, lut, &mut rgba);
            cells.base = sf::colors_from_display(grid, &rgba, frame.size[0]);
            return cells;
        }
    };
    if invert {
        for c in &mut cells.base {
            *c = egui::Color32::from_rgb(255 - c.r(), 255 - c.g(), 255 - c.b());
        }
    }
    cells
}

/// A build of cache levels 1–2 for one Surface pane, run on the Compute worker.
pub(super) struct SurfaceJob {
    frame: Arc<media::FrameData>,
    /// The source frame index, handed back as `shown`.
    f: usize,
    factor: usize,
    cell: sf::CellValue,
    grid_key: u64,
    /// The grid installed, when it is still current (only the tone moved).
    grid: Option<Arc<sf::Grid>>,
    cells_key: u64,
    tone: CellTone,
    ops: OpsState,
    palette: Option<Box<[[u8; 3]; 256]>>,
    extent: (f32, f32),
    centred: bool,
    inverted: bool,
    /// The source's Invert toggle (its colours), not the Z one.
    negative: bool,
}

pub(super) struct SurfaceBuilt {
    f: usize,
    grid_key: u64,
    grid: Arc<sf::Grid>,
    cells_key: u64,
    cells: sf::Cells,
}

/// Run a [`SurfaceJob`] (on the Compute worker, inside the CPU pool).
pub(super) fn build_surface(j: SurfaceJob) -> SurfaceBuilt {
    let grid = j.grid.unwrap_or_else(|| {
        let [w, h] = j.frame.size;
        Arc::new(sf::build_grid(&j.frame, [0, 0, w, h], j.factor, j.cell))
    });
    let mut ops = j.ops.lock().unwrap_or_else(|e| e.into_inner());
    let mut cells = surface_cells(
        &grid,
        &j.frame,
        j.tone,
        j.palette.as_deref(),
        j.extent,
        j.centred,
        j.negative,
        &mut ops,
    );
    drop(ops);
    if j.inverted {
        cells.invert(j.centred);
    }
    SurfaceBuilt {
        f: j.f,
        grid_key: j.grid_key,
        grid,
        cells_key: j.cells_key,
        cells,
    }
}

fn hash_of(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    f(&mut h);
    h.finish()
}

impl CimApp {
    /// Whether pane `idx` is a computed Surface pane (it draws a surface rather
    /// than a texture).
    pub(super) fn is_surface(&self, idx: usize) -> bool {
        self.panes[idx]
            .compute
            .as_ref()
            .is_some_and(|c| c.kind.is_surface() && c.computed)
    }

    /// The source pane of computed Surface pane `idx`.
    pub(super) fn surface_source(&self, idx: usize) -> Option<usize> {
        let c = self.panes[idx].compute.as_ref()?;
        if !(c.kind.is_surface() && c.computed) {
            return None;
        }
        self.pane_idx(c.source_id?)
    }

    /// The source frame Surface pane `idx` shows: the source pane's own
    /// (`frame_disp`, i.e. what Add/Sub read too) — it follows playback.
    pub(super) fn surface_frame(&self, idx: usize) -> Option<(usize, usize)> {
        let src = self.surface_source(idx)?;
        Some((src, self.frame_disp(src)))
    }

    /// Geometry-synced Surface panes share one 3D view: hand pane `idx`'s
    /// camera (angles, Z, zoom, pan) to every other synced, computed Surface
    /// pane. A no-op when `idx` itself is unsynced.
    pub(super) fn share_surface_camera(&mut self, idx: usize) {
        if !self.panes[idx].sync_geometry {
            return;
        }
        let Some(cam) = self.panes[idx]
            .compute
            .as_ref()
            .map(|c| c.surface.opts.camera)
        else {
            return;
        };
        for j in 0..self.panes.len() {
            if j != idx && self.panes[j].sync_geometry && self.is_surface(j) {
                if let Some(c) = self.panes[j].compute.as_mut() {
                    c.surface.opts.camera = cam;
                }
            }
        }
    }

    /// Surface pane `idx` joins the synced 3D view: it takes the camera of
    /// the first other synced Surface pane, if there is one.
    pub(super) fn adopt_surface_camera(&mut self, idx: usize) {
        if !self.panes[idx].sync_geometry || !self.is_surface(idx) {
            return;
        }
        let peer = (0..self.panes.len())
            .find(|&j| j != idx && self.panes[j].sync_geometry && self.is_surface(j))
            .and_then(|j| self.panes[j].compute.as_ref())
            .map(|c| c.surface.opts.camera);
        if let (Some(cam), Some(c)) = (peer, self.panes[idx].compute.as_mut()) {
            c.surface.opts.camera = cam;
        }
    }

    /// `recompute_pane` for a Surface: check the source and switch to the
    /// result. Nothing is computed here — `drive_surfaces` builds it from the
    /// frame shown, every update, so a recompute never drops the last surface.
    pub(super) fn recompute_surface(&mut self, idx: usize) {
        let has_source = self.panes[idx]
            .compute
            .as_ref()
            .and_then(|c| c.source_id)
            .and_then(|id| self.pane_idx(id))
            .is_some();
        if !has_source {
            self.set_surface_status(idx, t!("compute.err_source_gone").into_owned());
            return;
        }
        let fresh = self.panes[idx]
            .compute
            .as_ref()
            .is_some_and(|c| !c.computed);
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.computed = true;
        }
        if fresh {
            self.adopt_surface_camera(idx);
        }
    }

    fn set_surface_status(&mut self, idx: usize, msg: String) {
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.status = msg;
        }
    }

    /// Refresh every armed Surface pane's grid and cells (cache levels 1–2,
    /// see the module docs) from the frame its source shows. A frame not in
    /// memory yet is requested and the last surface stays up meanwhile — never
    /// a blank pane. A closed source sends the pane back to its form.
    pub(super) fn drive_surfaces(&mut self) {
        for i in 0..self.panes.len() {
            let Some(c) = self.panes[i].compute.as_ref() else {
                continue;
            };
            if !(c.kind.is_surface() && c.armed && c.computed) {
                continue;
            }
            let id = self.panes[i].id;
            let Some((src, f)) = self.surface_frame(i) else {
                // The source closed: back to the form, as an unconfigured pane.
                self.work.compute.cancel((id, JobKey::Surface));
                if let Some(c) = self.panes[i].compute.as_mut() {
                    c.computed = false;
                    c.armed = false;
                    c.source_id = None;
                    c.surface.clear();
                    c.status = t!("compute.err_source_gone").into_owned();
                }
                continue;
            };
            let Some(frame) = self.panes[src].media.resident(f) else {
                self.request(src, f);
                self.mark_surface_stale(i);
                continue;
            };
            let opts = self.panes[i].compute.as_ref().unwrap().surface.opts;
            let factor = opts.grid.factor(frame.size[0], frame.size[1]);
            let grid_key = hash_of(|h| (frame.uid(), factor, opts.cell as u8).hash(h));

            // Level 2's inputs: the source's tone exactly as its 2D pane draws.
            let src_vis = self.visual(src);
            let shown = self.display_of(src, &frame);
            let (curve, negative) = (shown.curve, shown.invert);
            let tone = cell_tone(src_vis.contrast, curve, self.ops_of(src), &frame);
            let palette = crate::tone::uses_colormap(src_vis.contrast, &frame)
                .then_some(src_vis.tone.palette);
            let extent = if src_vis.tone.global {
                self.panes[src]
                    .media
                    .resident_extent()
                    .unwrap_or_else(|| frame.value_extent())
            } else {
                frame.value_extent()
            };
            let cells_key = hash_of(|h| {
                grid_key.hash(h);
                tone.hash(h);
                palette.map(|p| p.id()).hash(h);
                (extent.0.to_bits(), extent.1.to_bits()).hash(h);
                (opts.centred, opts.inverted, negative).hash(h);
            });

            let c = self.panes[i].compute.as_mut().unwrap();
            let sv = &mut c.surface;
            let grid = sv
                .grid
                .as_ref()
                .filter(|g| g.0 == grid_key)
                .map(|g| g.1.clone());
            if grid.is_some() && sv.cells.as_ref().map(|c| c.0) == Some(cells_key) {
                sv.shown = Some(f);
                sv.stale = false;
                c.status.clear();
                continue;
            }
            // One build per pane at a time: the newest frame's is asked for
            // once the one on its way lands.
            if !self.work.compute.in_flight((id, JobKey::Surface)) {
                self.work.compute.request_urgent(
                    (id, JobKey::Surface),
                    ComputeJob::Surface(SurfaceJob {
                        frame,
                        f,
                        factor,
                        cell: opts.cell,
                        grid_key,
                        grid,
                        cells_key,
                        tone,
                        ops: sv.ops.clone(),
                        palette: palette.map(|p| Box::new(*p.table())),
                        extent,
                        centred: opts.centred,
                        inverted: opts.inverted,
                        negative,
                    }),
                );
            }
            self.mark_surface_stale(i);
        }
    }

    /// Install a Surface build that landed on the Compute worker.
    pub(super) fn install_surface(&mut self, idx: usize, built: SurfaceBuilt) {
        let Some(c) = self.panes[idx]
            .compute
            .as_mut()
            .filter(|c| c.kind.is_surface() && c.computed)
        else {
            return;
        };
        let sv = &mut c.surface;
        sv.grid = Some((built.grid_key, built.grid));
        sv.cells = Some((built.cells_key, built.cells));
        sv.shown = Some(built.f);
        c.status.clear();
    }

    /// Surface pane `idx` waits for its source frame or its build: flagged
    /// for the windowless export, and a status while nothing is up yet.
    fn mark_surface_stale(&mut self, idx: usize) {
        let Some(c) = self.panes[idx].compute.as_mut() else {
            return;
        };
        c.surface.stale = true;
        if c.surface.cells.is_none() {
            c.status = t!("surface.waiting").into_owned();
        }
    }

    /// Every computed Surface pane shows what its source shows (the windowless
    /// export waits for it).
    pub(super) fn surfaces_settled(&self) -> bool {
        self.panes.iter().all(|p| {
            p.compute.as_ref().is_none_or(|c| {
                !(c.kind.is_surface() && c.armed && c.computed)
                    || (c.surface.cells.is_some() && !c.surface.stale)
            })
        })
    }

    /// The source pixel under screen `pos` on Surface pane `idx` — the probe,
    /// and what the other panes' cursor dot follows — as a cursor position
    /// (the pixel's centre). Picks against the mesh last painted.
    pub(super) fn surface_hover(&self, idx: usize, pos: Pos2) -> Option<Vec2> {
        let sv = &self.panes[idx].compute.as_ref()?.surface;
        let m = sv.mesh.as_ref()?;
        let [gx, gy] = sf::pick(&m.projected, pos)?;
        let ([x, y], _) = sv.probe(gx, gy)?;
        Some(Vec2::new(x as f32 + 0.5, y as f32 + 0.5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::Curve;
    use crate::imageproc::{Ops, PaneOps};
    use crate::media::{FrameData, Samples};

    /// A dim 16-bit frame: values 1000..1255, nowhere near 65535.
    fn dim() -> FrameData {
        let v: Vec<u16> = (0..256).map(|i| 1000 + i as u16).collect();
        FrameData::new([16, 16], 1, Samples::U16(v))
    }

    fn state() -> (PaneOps, media::ToneLut) {
        Default::default()
    }

    /// The colours read off a rendered image are the curve's colours exactly
    /// when each point is one pixel (with no operator library loaded the
    /// render is the plain LUT one), and a block's under Max / Min are its
    /// extreme pixel's.
    #[test]
    fn display_colours_match_the_render_they_are_read_from() {
        let f = dim();
        let curve = Curve::linear(1000.0, 1255.0);
        let ops = Ops::default();
        let grid = sf::build_grid(&f, [0, 0, 16, 16], 1, sf::CellValue::Mean);
        let ext = f.value_extent();
        let plain = surface_cells(
            &grid,
            &f,
            CellTone::Curve(curve),
            None,
            ext,
            false,
            false,
            &mut state(),
        );
        let read = surface_cells(
            &grid,
            &f,
            CellTone::Ops(curve, ops),
            None,
            ext,
            false,
            false,
            &mut state(),
        );
        assert_eq!(plain.base, read.base);
        assert_eq!(plain.h, read.h);

        // Invert turns the colours over the same way on either path.
        let neg = |tone| surface_cells(&grid, &f, tone, None, ext, false, true, &mut state());
        let (np, nr) = (neg(CellTone::Curve(curve)), neg(CellTone::Ops(curve, ops)));
        assert_eq!(np.base, nr.base);
        for (a, b) in plain.base.iter().zip(&np.base) {
            assert_eq!(b.r(), 255 - a.r());
        }

        let grid = sf::build_grid(&f, [0, 0, 16, 16], 4, sf::CellValue::Max);
        let read = surface_cells(
            &grid,
            &f,
            CellTone::Ops(curve, ops),
            None,
            ext,
            false,
            false,
            &mut state(),
        );
        let at = grid.at.as_ref().unwrap();
        let map = curve.map_u8();
        for (c, &[x, y]) in read.base.iter().zip(at) {
            let g = map(1000.0 + (y * 16 + x) as f32);
            assert_eq!(*c, egui::Color32::from_gray(g));
        }
    }

    /// An operator tone whose operators can't run falls back to the default
    /// Linear clip: a dim frame is spread over the levels instead of mapping
    /// to black under the full 0..65535 window.
    #[test]
    fn an_operator_tone_without_its_operators_is_not_black() {
        let f = dim();
        let full = Curve::linear(0.0, 65535.0);
        let lut_alpha = Ops {
            lut_alpha: true,
            ..Default::default()
        };
        let tone = cell_tone(ContrastMode::LutAlpha, full, lut_alpha, &f);
        if crate::imageproc::ops_active(&f, lut_alpha) {
            return; // a library is loaded: the operators' output is used instead
        }
        assert!(matches!(tone, CellTone::DefaultClip));
        let grid = sf::build_grid(&f, [0, 0, 16, 16], 1, sf::CellValue::Mean);
        let cells = surface_cells(
            &grid,
            &f,
            tone,
            None,
            f.value_extent(),
            false,
            false,
            &mut state(),
        );
        let brightest = cells.base.iter().map(|c| c.r()).max().unwrap();
        assert!(brightest > 200, "brightest level {brightest}");
        // A Linear source keeps its own curve.
        assert!(matches!(
            cell_tone(ContrastMode::Linear, full, Ops::default(), &f),
            CellTone::Curve(_)
        ));
    }
}
