//! The **Surface** Compute pane's state and refresh (§9 "Surface"): which
//! source frame it shows, and the two caches it is built from. The maths is
//! `crate::surface`; the drawing, HUD and camera input are
//! canvas/surface_ui.rs.
//!
//! Three cache levels, each rebuilt only when its own inputs move — so an
//! orbit never re-reads the frame and a frame change never re-reads the tone:
//! 1. the **grid** (block means) — source frame, region, grid factor;
//! 2. the **cells** (heights + base colours) — the grid, the source's tone
//!    curve / palette, the height mode and the extent heights normalise to;
//! 3. the **mesh** (projected and painted, in `SurfaceView::mesh`) — the cells,
//!    the camera, the look and the pane rect.
//!
//! Levels 1–2 are refreshed by `drive_surfaces`, from `refresh_auto_compute`
//! before textures are staged; level 3 at draw time, when the rect is known.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::surface::{self as sf, RegionSel, SurfaceOpts};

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

/// A Surface pane: its options (form + HUD) and caches. Lives in every
/// `Compute` (boxed), so the form remembers the Surface choices.
#[derive(Default)]
pub(super) struct SurfaceView {
    pub(super) opts: SurfaceOpts,
    /// The source frame a non-following surface holds: set when it is
    /// computed (the frame shown then) or by a replayed `fr<N>`.
    pub(super) pinned: Option<usize>,
    grid: Option<(u64, sf::Grid)>,
    pub(super) cells: Option<(u64, sf::Cells)>,
    /// The source frame the current grid was built from.
    pub(super) shown: Option<usize>,
    pub(super) mesh: Option<MeshCache>,
    /// A drag fell back to a coarser mesh (a full one missed the frame
    /// budget); cleared on release, which restores the full grid.
    pub(super) coarse: bool,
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

    /// The source frame Surface pane `idx` shows: the source pane's own (Follow
    /// playback — `frame_disp`, i.e. what Add/Sub read too), else the pinned one.
    pub(super) fn surface_frame(&self, idx: usize) -> Option<(usize, usize)> {
        let src = self.surface_source(idx)?;
        let c = self.panes[idx].compute.as_ref()?;
        let f = if c.surface.opts.follow {
            self.frame_disp(src)
        } else {
            let n = self.panes[src].media.frame_count().max(1);
            c.surface.pinned.unwrap_or(0).min(n - 1)
        };
        Some((src, f))
    }

    /// `recompute_pane` for a Surface: check the source and switch to the
    /// result. Nothing is computed here — `drive_surfaces` builds it from the
    /// frame shown, every update, so a recompute never drops the last surface.
    pub(super) fn recompute_surface(&mut self, idx: usize) {
        let Some(src) = self.panes[idx]
            .compute
            .as_ref()
            .and_then(|c| c.source_id)
            .and_then(|id| self.pane_idx(id))
        else {
            self.set_surface_status(idx, t!("compute.err_source_gone").into_owned());
            return;
        };
        let now = self.frame_disp(src);
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.computed = true;
            c.surface.pinned.get_or_insert(now);
        }
    }

    fn set_surface_status(&mut self, idx: usize, msg: String) {
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.status = msg;
        }
    }

    /// The source-pixel rect `[x, y, w, h]` a surface covers on a `size` frame:
    /// the whole frame, or the stats zone clipped to it (the whole frame again
    /// when there is no zone, or it misses).
    fn surface_region(&self, opts: &SurfaceOpts, size: [usize; 2]) -> [usize; 4] {
        let whole = [0, 0, size[0], size[1]];
        if opts.region != RegionSel::Zone {
            return whole;
        }
        let Some(z) = self.stats_region else {
            return whole;
        };
        let x0 = z.min.x.floor().max(0.0) as usize;
        let y0 = z.min.y.floor().max(0.0) as usize;
        let x1 = (z.max.x.ceil().max(0.0) as usize).min(size[0]);
        let y1 = (z.max.y.ceil().max(0.0) as usize).min(size[1]);
        if x1 <= x0 || y1 <= y0 {
            return whole;
        }
        [x0, y0, x1 - x0, y1 - y0]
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
            let Some((src, f)) = self.surface_frame(i) else {
                // The source closed: back to the form, as an unconfigured pane.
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
                let waiting = self.panes[i]
                    .compute
                    .as_ref()
                    .is_some_and(|c| c.surface.cells.is_none());
                if waiting {
                    self.set_surface_status(i, t!("surface.waiting").into_owned());
                }
                continue;
            };
            let opts = self.panes[i].compute.as_ref().unwrap().surface.opts;
            let region = self.surface_region(&opts, frame.size);
            let factor = opts.grid.factor(region[2], region[3]);
            let grid_key = hash_of(|h| (frame.uid(), region, factor, opts.cell as u8).hash(h));

            // Level 2's inputs: the source's tone exactly as its 2D pane draws.
            let src_vis = self.visual(src);
            let curve = self.tone_curve(src, &frame);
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
                curve.hash(h);
                palette.map(|p| p.id()).hash(h);
                (opts.height == sf::HeightFrom::Display).hash(h);
                (extent.0.to_bits(), extent.1.to_bits()).hash(h);
                opts.centred.hash(h);
            });

            let c = self.panes[i].compute.as_mut().unwrap();
            let sv = &mut c.surface;
            if sv.grid.as_ref().map(|g| g.0) != Some(grid_key) {
                let g = crate::cpu::install(|| sf::build_grid(&frame, region, factor, opts.cell));
                sv.grid = Some((grid_key, g));
            }
            if sv.cells.as_ref().map(|c| c.0) != Some(cells_key) {
                let g = &sv.grid.as_ref().unwrap().1;
                let cells = sf::tone_cells(
                    g,
                    curve,
                    palette.map(|p| p.table()),
                    opts.height,
                    extent,
                    opts.centred,
                );
                sv.cells = Some((cells_key, cells));
            }
            sv.shown = Some(f);
            c.status.clear();
        }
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
