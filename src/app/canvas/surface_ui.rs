//! A computed **Surface** pane (§9 "Surface"): the source frame as a lit 3D
//! height field, painted from the cached mesh (`app/surface.rs`), with its
//! base plate, value axis, axis labels, the stats zone draped over it, the
//! hover probe, the orbit indicator and the floating HUD (Z, grid, cell value,
//! centre on mean, reset). Input: drag orbits (under the surface too),
//! Shift-drag pans, the wheel zooms about the pane centre, a
//! double-click off the surface resets the view; Ctrl-drag still
//! reorders the pane and Ctrl+wheel still steps the frame, as on every pane.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::{center_vec, Orient};
use crate::app::surface::MeshCache;
use crate::app::*;
use crate::surface::{self as sf, CellValue, GridSel};
use crate::tone::Stretch;

/// The pane's background (darker than an image pane's, so the lit surface
/// stands out).
const SURFACE_BG: Color32 = Color32::from_rgb(0x0e, 0x0e, 0x0e);
/// The pane's background in an export: the export's own background, 0.
const EXPORT_BG: Color32 = Color32::BLACK;
const PLATE_FILL: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
const PLATE_EDGE: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3a);
const FRONT_EDGE: Color32 = Color32::from_rgb(0x7a, 0x7a, 0x7a);
const AXIS: Color32 = Color32::from_rgb(0x6a, 0x6a, 0x6a);
const MUTED: Color32 = Color32::from_rgb(0x9a, 0x9a, 0x9a);
/// The stats zone's cyan, as its 2D outline.
const ZONE: Color32 = Color32::from_rgb(0x3f, 0xd0, 0xe0);
/// Background kept around a Surface's drawing in an export (points).
const CONTENT_MARGIN: f32 = 12.0;
/// Below this width the orbit indicator goes and the HUD keeps only Reset.
const NARROW: f32 = 360.0;
/// Room kept under the surface for the HUD.
const HUD_H: f32 = 34.0;
/// A drag whose frames take longer than this falls back to a coarser mesh
/// until release (seconds).
const DRAG_BUDGET: f32 = 0.040;
/// Grid points a coarse (dragging) mesh keeps, about.
const COARSE_CELLS: usize = 20_000;

impl CimApp {
    /// Draw computed Surface pane `idx` in `cell` and handle its input — the
    /// Surface branch of `draw_pane`.
    pub(super) fn draw_surface_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        cell: Rect,
    ) {
        let pane_id = self.panes[idx].id;
        let area = self.bleed(cell);
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, SURFACE_BG);

        // The same floating chrome strips as an image pane (`draw_pane`).
        let (top_in, bot_in) = self.chrome_insets(cell);
        let header_strip = Rect::from_min_size(
            Pos2::new(cell.min.x, cell.min.y + top_in),
            Vec2::new(cell.width(), HEADER_H),
        );
        let footer_strip = Rect::from_min_max(
            Pos2::new(cell.min.x, cell.max.y - bot_in - FOOTER_H),
            Pos2::new(cell.max.x, cell.max.y - bot_in),
        );
        let chrome = self.show_chrome;
        let narrow = cell.width() < NARROW;
        let plot = self.surface_plot(cell);

        // ---- input -------------------------------------------------------
        let resp = ui.interact(area, Id::unique(("pane", idx)), Sense::click_and_drag());
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let over_chrome =
            chrome && hover.is_some_and(|p| header_strip.contains(p) || footer_strip.contains(p));
        let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        let (mut opts, mut coarse) = {
            let sv = &self.panes[idx].compute.as_ref().unwrap().surface;
            (sv.opts, sv.coarse)
        };
        let mut cam = opts.camera;
        let cam_before = cam;
        if resp.hovered() && !over_chrome {
            let scroll = wheel_delta(ctx);
            if scroll != 0.0 {
                if self.wheel_scrub(scroll, ctx) {
                } else {
                    // About the pane centre: the pan scales with the zoom.
                    let k = (scroll * zoom_speed(ctx)).exp();
                    let z = (cam.zoom * k).clamp(0.05, 50.0);
                    cam.pan *= z / cam.zoom;
                    cam.zoom = z;
                }
            }
        }
        if !over_chrome && ctrl && resp.drag_started_by(PointerButton::Primary) {
            self.start_pane_drag(ctx, idx, cell); // Ctrl-drag reorders, as on any pane
        }
        let dragging = resp.dragged_by(PointerButton::Primary) && self.drag_src.is_none();
        if dragging {
            let d = resp.drag_delta();
            if shift {
                cam.pan += d; // a pan only slides the picture: never coarse
            } else {
                cam.orbit(d);
                if ctx.input(|i| i.unstable_dt) > DRAG_BUDGET {
                    coarse = true;
                }
            }
        } else {
            coarse = false; // released: the full grid again
        }
        if !over_chrome && resp.clicked() {
            self.current = idx;
        }

        // ---- the mesh (rebuilt only when its key moves) ---------------------
        // The DAI camera rotation turns the footprint (the azimuth), not the
        // user's camera: the HUD and the orbit readout keep the user's angle.
        let shown_cam = self.surface_camera(idx, cam);
        let have = self.surface_mesh(idx, plot, &shown_cam, opts.centred, coarse && dragging);

        // Double-click on the background (off the surface) resets the view.
        if resp.double_clicked()
            && !over_chrome
            && hover.is_none_or(|p| self.surface_hover(idx, p).is_none())
        {
            cam.reset();
        }

        if have {
            self.paint_surface(&painter, idx, plot);
            let probe =
                hover.filter(|p| resp.hovered() && !over_chrome && !dragging && plot.contains(*p));
            self.paint_probe(&painter, idx, probe);
        }

        // ---- overlays: orbit indicator, HUD, status, chrome -----------------
        let header_bottom = if chrome {
            header_strip.bottom()
        } else {
            cell.top()
        };
        if chrome && !narrow {
            if let Some(m) = self.surface_cache(idx) {
                orbit_indicator(&painter, &m.proj, &cam, cell, header_bottom);
            }
        }
        if chrome {
            let factor = self.panes[idx]
                .compute
                .as_ref()
                .and_then(|c| c.surface.geom())
                .map(|g| (g.factor, sf::finest_factor(g.size[0], g.size[1])));
            let hud_pos = Pos2::new(cell.left() + 10.0, footer_strip.top() - 6.0);
            if hud(
                ctx, pane_id, hud_pos, cell, narrow, &mut opts, &mut cam, factor,
            ) {
                ctx.request_repaint(); // a new grid is built next update
            }
        }
        opts.camera = cam;
        {
            let sv = &mut self.panes[idx].compute.as_mut().unwrap().surface;
            sv.opts = opts;
            sv.coarse = coarse;
        }
        if cam != cam_before {
            self.share_surface_camera(idx);
        }
        if chrome {
            self.draw_compute_ui(ctx, idx, cell, header_bottom - cell.top());
            self.draw_header(ui, idx, header_strip);
            self.draw_footer(ui, idx, footer_strip, bot_in == 0.0);
        }
    }

    /// `cam` as Surface pane `idx` is drawn with: its azimuth turned by the
    /// DAI camera rotation of the frame shown (`surface_dai_deg`), so the
    /// x / y axes turn as the source's 2D pane does.
    pub(in crate::app) fn surface_camera(&self, idx: usize, cam: sf::Camera) -> sf::Camera {
        turned(cam, self.surface_dai_deg(idx))
    }

    /// The rect the surface is fitted into within its pane `cell`: the cell
    /// less the header, the footer and the HUD's room when the chrome shows.
    /// The export fits into the same one, so it lands where the pane shows it.
    pub(in crate::app) fn surface_plot(&self, cell: Rect) -> Rect {
        let mut plot = cell;
        if self.show_chrome {
            let (top_in, bot_in) = self.chrome_insets(cell);
            plot.min.y = cell.min.y + top_in + HEADER_H;
            plot.max.y = cell.max.y - bot_in - FOOTER_H - HUD_H;
        }
        plot.shrink(4.0)
    }

    /// Surface pane `idx` as it shows in pane `cell` — background, plate,
    /// axis, surface, labels, draped zone; no probe, indicator or HUD — as a
    /// drawing of any of its source's frames at `k` pixels per point into an
    /// RGB frame covering `cell` (`[w, h]`): what the export composites for it,
    /// frame by frame, so the surface moves in a video as it does live. The
    /// very shapes the pane paints, tessellated by egui and rasterised on the
    /// CPU (`crate::raster`), always on the full grid. Each frame's grid and
    /// cells are built as `drive_surfaces` builds them, under the source's
    /// tone as it is now (its manual or global window kept; a per-frame one
    /// re-measured on each frame). What frames the surface is laid out once
    /// here (it never depends on the heights). `None` before the surface has
    /// cells.
    pub(in crate::app) fn surface_draw(
        &self,
        ctx: &egui::Context,
        idx: usize,
        cell: Rect,
        k: f32,
    ) -> Option<(crate::export::SurfaceDraw, [usize; 2])> {
        let sv = &self.panes[idx].compute.as_ref()?.surface;
        let geom = sv.geom()?;
        sv.cells.as_ref()?;
        let src = self.surface_source(idx)?;
        let opts = sv.opts;
        let plot = self.surface_plot(cell);
        let w = ((cell.width() * k).round() as usize).max(1);
        let h = ((cell.height() * k).round() as usize).max(1);
        let clip = plot.expand(4.0).intersect(cell);

        // The DAI rotation of each of the source's frames (degrees), in the
        // index space the export reads it in; past its end, the one shown.
        let dai: Vec<f32> = if self.panes[idx].dai_rotate {
            (0..self.export_timeline(src).0)
                .map(|f| self.dai_rotation_at(src, f))
                .collect()
        } else {
            Vec::new()
        };
        let dai_now = self.surface_dai_deg(idx);

        // The surface's frame, tessellated once per DAI angle (it turns with
        // the footprint). A painter only to lay the labels out (nothing is
        // added to it).
        let painter = egui::Painter::new(ctx.clone(), egui::LayerId::background(), cell);
        let tess = |shapes: Vec<egui::Shape>| {
            let clipped = shapes
                .into_iter()
                .map(|shape| egui::epaint::ClippedShape::new(clip, shape))
                .collect();
            ctx.tessellate(clipped, k)
        };
        let mut frames = std::collections::HashMap::new();
        for a in dai.iter().copied().chain([dai_now]) {
            frames.entry(a.to_bits()).or_insert_with(|| {
                let proj =
                    sf::Projector::new(&turned(opts.camera, a), plot, geom.size, opts.centred);
                let (under, over) = frame_shapes(&laid_out(&painter), &geom, &proj);
                (tess(under), tess(over))
            });
        }
        // After the layout: it is what puts the labels' glyphs in the atlas.
        let atlas = ctx.fonts(|f| f.image());
        let options = ctx.tessellation_options(|o| *o);

        // The source's tone, as `drive_surfaces` reads it.
        let src_vis = self.visual(src);
        let shown = self.panes[src].media.resident(self.frame_disp(src));
        let (window, clip_pct, region) = match (self.shares_control_tone(src), &shown) {
            (true, Some(f)) => (Some(self.tone_curve(src, f)), Stretch::Full, None),
            _ => match self.own_window(src) {
                ToneWindow::Fixed(curve) => (Some(curve), Stretch::Full, None),
                ToneWindow::Frame { clip, region } => (None, clip, region),
            },
        };
        let contrast = src_vis.contrast;
        // Bits and Invert, as the source's 2D pane renders (`render_curve`).
        let keep = !src_vis.tone.bits_off;
        let negative = src_vis.tone.invert;
        let palette = Box::new(*src_vis.tone.palette.table());
        let extent = src_vis
            .tone
            .global
            .then(|| self.panes[src].media.resident_extent())
            .flatten();
        let zone = self.stats_region;
        // The zone covers the source's pixels as its pane is oriented on each
        // frame (its DAI angle moves with the frame, the user's doesn't).
        let src_flip = self.flip_of(src);
        let src_rot = self.rotation_of(src).to_radians();
        let src_dai: Vec<f32> = if self.panes[src].dai_rotate {
            (0..self.export_timeline(src).0)
                .map(|f| self.dai_rotation_at(src, f).to_radians())
                .collect()
        } else {
            Vec::new()
        };
        let src_dai_now = self.dai_rotation(src).to_radians();
        // The export's own operator instances, for a source that runs them
        // (`CellTone::Ops`): the draw owns them, one exported frame at a time.
        let src_ops = self.ops_of(src);
        let mut ops_state = Default::default();

        let draw = move |frame: &media::FrameData, f: usize| {
            let angle = dai.get(f).copied().unwrap_or(dai_now);
            let camera = turned(opts.camera, angle);
            let (under, over) = &frames[&angle.to_bits()];
            let [fw, fh] = frame.size;
            let factor = opts.grid.factor(fw, fh);
            let palette = crate::tone::uses_colormap(contrast, frame).then_some(&*palette);
            let extent = extent.unwrap_or_else(|| frame.value_extent());
            let (grid, mut cells) = crate::cpu::install(|| {
                let grid = sf::build_grid(frame, [0, 0, fw, fh], factor, opts.cell);
                let curve = window
                    .unwrap_or_else(|| {
                        let (lo, hi) = crate::tone::frame_bounds(frame, clip_pct, region);
                        crate::curve::Curve::linear(lo, hi)
                    })
                    .for_frame(keep, frame.is_float());
                let tone = crate::app::surface::cell_tone(contrast, curve, src_ops, frame);
                let cells = crate::app::surface::surface_cells(
                    &grid,
                    frame,
                    tone,
                    palette,
                    extent,
                    opts.centred,
                    negative,
                    &mut ops_state,
                );
                (grid, cells)
            });
            if opts.inverted {
                cells.invert(opts.centred);
            }
            let m = mesh_cache(&grid.geom, &cells, &camera, plot, opts.centred, 1, 0);
            let mut prims = under.clone();
            prims.push(egui::epaint::ClippedPrimitive {
                clip_rect: clip,
                primitive: egui::epaint::Primitive::Mesh(
                    Arc::try_unwrap(m.mesh).unwrap_or_else(|m| (*m).clone()),
                ),
            });
            prims.extend(over.iter().cloned());
            let orient = Orient::compose(
                src_flip,
                src_rot,
                src_dai.get(f).copied().unwrap_or(src_dai_now),
            );
            if let Some(line) = zone.and_then(|z| {
                let quad = zone_quad(orient, frame.size, z);
                zone_line(sf::drape(&grid.geom, &cells, &m.proj, &quad))
            }) {
                let mut t =
                    egui::epaint::Tessellator::new(k, options, atlas.resolution(), Vec::new());
                prims
                    .extend(t.tessellate_shapes(vec![egui::epaint::ClippedShape::new(clip, line)]));
            }
            let rgb = crate::raster::rasterize(&prims, &atlas, cell.min, k, [w, h], EXPORT_BG);
            media::FrameData::new([w, h], 3, media::Samples::U8(rgb))
        };
        Some((Box::new(draw), [w, h]))
    }

    /// Surface pane `idx` as the export draws it into `cell` — background
    /// included, in `cell`'s coordinates — for the export panel's preview.
    /// The pane's own mesh when it is fitted alike (the usual case: the cell
    /// is the pane's), else one built for `cell`.
    pub(in crate::app) fn surface_preview_shapes(
        &self,
        painter: &egui::Painter,
        idx: usize,
        cell: Rect,
    ) -> Vec<egui::Shape> {
        let Some(sv) = self.panes[idx].compute.as_ref().map(|c| &c.surface) else {
            return Vec::new();
        };
        let (Some(geom), Some((_, cells))) = (sv.geom(), sv.cells.as_ref()) else {
            return Vec::new();
        };
        let plot = self.surface_plot(cell);
        let fresh;
        let m = match sv.mesh.as_ref().filter(|m| m.plot == plot) {
            Some(m) => m,
            None => {
                let cam = self.surface_camera(idx, sv.opts.camera);
                fresh = mesh_cache(&geom, cells, &cam, plot, sv.opts.centred, 1, 0);
                &fresh
            }
        };
        let mut out = vec![egui::Shape::rect_filled(cell, 0.0, EXPORT_BG)];
        out.extend(self.surface_shapes(&laid_out(painter), idx, m));
        out
    }

    /// The part of `cell` Surface pane `idx` actually draws in when fitted into
    /// it — surface, plate, axis and labels, plus a small margin — so an
    /// export keeps the surface, not the empty background a tall or wide cell
    /// leaves around it (`pane_content_in`). Labels are taken at an estimate
    /// of their size: no fonts here. `None` before the surface has cells.
    pub(in crate::app) fn surface_content(&self, idx: usize, cell: Rect) -> Option<Rect> {
        let sv = &self.panes[idx].compute.as_ref()?.surface;
        let geom = sv.geom()?;
        let (_, cells) = sv.cells.as_ref()?;
        let plot = self.surface_plot(cell);
        let fresh;
        let m = match sv.mesh.as_ref().filter(|m| m.plot == plot) {
            Some(m) => m,
            None => {
                // The points are all the bounds need: no mesh.
                let cam = self.surface_camera(idx, sv.opts.camera);
                fresh = mesh_cache(&geom, cells, &cam, plot, sv.opts.centred, 0, 0);
                &fresh
            }
        };
        let boxed = |pos: Pos2, align: Align2, s: String, font: FontId| {
            let n = s.chars().count() as f32;
            let size = Vec2::new(n * font.size * 0.62, font.size * 1.3);
            egui::Shape::rect_filled(align.anchor_size(pos, size), 0.0, MUTED)
        };
        let drawn = self
            .surface_shapes(&boxed, idx, m)
            .iter()
            .map(|s| s.visual_bounding_rect())
            .chain(
                m.projected
                    .pts
                    .iter()
                    .filter(|p| p.is_finite())
                    .map(|&p| Rect::from_min_max(p, p)),
            )
            .fold(Rect::NOTHING, |a, r| a.union(r));
        let clip = plot.expand(4.0).intersect(cell);
        let r = drawn.intersect(clip).expand(CONTENT_MARGIN).intersect(cell);
        r.is_positive().then_some(r)
    }

    fn surface_cache(&self, idx: usize) -> Option<&MeshCache> {
        self.panes[idx].compute.as_ref()?.surface.mesh.as_ref()
    }

    /// Make pane `idx`'s mesh current for `cam` in `plot` (cache level 3):
    /// rebuilt only when the cells, the camera, centring, the rect or the
    /// drag fallback changed. `false` while there are no cells yet.
    fn surface_mesh(
        &mut self,
        idx: usize,
        plot: Rect,
        cam: &sf::Camera,
        centred: bool,
        coarse: bool,
    ) -> bool {
        let sv = &mut self.panes[idx].compute.as_mut().unwrap().surface;
        let Some(geom) = sv.geom() else {
            return false;
        };
        let Some((cells_key, cells)) = sv.cells.as_ref() else {
            return false;
        };
        let stride = if coarse {
            let n = geom.dims[0] * geom.dims[1];
            ((n as f32 / COARSE_CELLS as f32).sqrt().ceil() as usize).max(1)
        } else {
            1
        };
        let key = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            cells_key.hash(&mut h);
            for v in [cam.az, cam.el, cam.z, cam.zoom, cam.pan.x, cam.pan.y] {
                v.to_bits().hash(&mut h);
            }
            for v in [plot.min.x, plot.min.y, plot.max.x, plot.max.y] {
                v.to_bits().hash(&mut h);
            }
            (centred, stride).hash(&mut h);
            h.finish()
        };
        if sv.mesh.as_ref().map(|m| m.key) != Some(key) {
            sv.mesh = Some(mesh_cache(&geom, cells, cam, plot, centred, stride, key));
        }
        true
    }

    /// Paint the surface (`surface_shapes`) from the pane's cached mesh.
    fn paint_surface(&self, painter: &egui::Painter, idx: usize, plot: Rect) {
        let Some(m) = self.surface_cache(idx) else {
            return;
        };
        let clip = plot.expand(4.0).intersect(painter.clip_rect());
        painter
            .with_clip_rect(clip)
            .extend(self.surface_shapes(&laid_out(painter), idx, m));
    }

    /// The base plate, the value axis, the surface (`m`), the plate's front
    /// edges, the axis labels and the draped stats zone — back to front. Shared
    /// by the pane, the export (`surface_draw`) and its bounds
    /// (`surface_content`); `text` makes a label's shape (`laid_out`, or a box
    /// of its size).
    fn surface_shapes(&self, text: &TextShape<'_>, idx: usize, m: &MeshCache) -> Vec<egui::Shape> {
        let sv = &self.panes[idx].compute.as_ref().unwrap().surface;
        let (Some(geom), Some((_, cells))) = (sv.geom(), sv.cells.as_ref()) else {
            return Vec::new();
        };
        let (mut out, over) = frame_shapes(text, &geom, &m.proj);
        out.push(egui::Shape::Mesh(m.mesh.clone()));
        out.extend(over);
        let src = self.surface_source(idx);
        out.extend(self.stats_region.zip(src).and_then(|(zone, src)| {
            let quad = zone_quad(self.pane_orient(src), self.disp_size(src), zone);
            zone_line(sf::drape(&geom, cells, &m.proj, &quad))
        }));
        out
    }

    /// The probe at `hover` (front-most surface point: dot, stem, readout), or
    /// — when another pane has the cursor — the dot where that pixel is.
    fn paint_probe(&self, painter: &egui::Painter, idx: usize, hover: Option<Pos2>) {
        let sv = &self.panes[idx].compute.as_ref().unwrap().surface;
        let (Some(m), Some(geom), Some((_, cells))) =
            (sv.mesh.as_ref(), sv.geom(), sv.cells.as_ref())
        else {
            return;
        };
        let white = Color32::WHITE;
        let stem = |p: Pos2| {
            painter.line_segment(
                [p, p - Vec2::new(0.0, 34.0)],
                Stroke::new(1.0, Color32::from_white_alpha(178)),
            );
        };
        if let Some(pos) = hover {
            let Some([gx, gy]) = sf::pick(&m.projected, pos) else {
                return;
            };
            // Under Max / Min the probe snaps to the point's extreme pixel.
            let Some(([x, y], [gx, gy])) = sv.probe(gx, gy) else {
                return;
            };
            let Some(sp) = sf::surface_point(&geom, cells, &m.proj, gx, gy) else {
                return;
            };
            stem(sp);
            painter.circle_filled(sp, 3.0, white);
            let value = self
                .surface_frame(idx)
                .and_then(|(src, f)| self.panes[src].media.resident(f))
                .map(|fr| {
                    let s = fr.pixel_string(x, y);
                    s.parse::<usize>().map(sf::group).unwrap_or(s)
                })
                .unwrap_or_else(|| "…".into());
            let text = format!(
                "x {} · y {}\n{} {}",
                sf::group(x),
                sf::group(y),
                t!("surface.value"),
                value
            );
            let galley =
                painter.layout_no_wrap(text, FontId::monospace(11.0), Color32::from_gray(0xe8));
            let at = sp + Vec2::new(8.0, -34.0 - galley.size().y - 6.0);
            let bg = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(8.0, 4.0));
            // Kept inside the pane.
            let shift = Vec2::new(
                (painter.clip_rect().right() - 2.0 - bg.right()).min(0.0),
                (painter.clip_rect().top() + 2.0 - bg.top()).max(0.0),
            );
            let bg = bg.translate(shift);
            painter.rect(
                bg,
                3.0,
                Color32::from_gray(0x11),
                Stroke::new(1.0, Color32::from_gray(0x4a)),
                egui::StrokeKind::Inside,
            );
            painter.galley(at + shift, galley, Color32::from_gray(0xe8));
        } else if self.config.cursor_dot && self.cursor_pane != Some(idx) {
            // Another pane's cursor, at the same source pixel here.
            let Some(ci) = self.cursor_img else {
                return;
            };
            let Some([gx, gy]) = geom.grid_of_pixel(ci.x, ci.y) else {
                return;
            };
            if let Some(sp) = sf::surface_point(&geom, cells, &m.proj, gx, gy) {
                stem(sp);
                painter.circle(
                    sp,
                    3.5,
                    Color32::from_rgb(235, 40, 40),
                    Stroke::new(1.0, Color32::from_black_alpha(160)),
                );
            }
        }
    }
}

/// Stats zone `zone` in the source pixels it covers on a pane oriented by
/// `o` showing a `size` image. The zone is held in the pane's unrotated view
/// frame — drawn axis-aligned on screen — so on a turned or mirrored pane its
/// pixels are its corners taken back through the orientation about the image
/// centre (`rot_screen_to_img`'s rule, in image space: the view is a
/// similarity).
fn zone_quad(o: Orient, size: [usize; 2], zone: Rect) -> [Pos2; 4] {
    let c = center_vec(size).to_pos2();
    [
        zone.left_top(),
        zone.right_top(),
        zone.right_bottom(),
        zone.left_bottom(),
    ]
    .map(|p| o.invert(p, c))
}

/// `cam` with its azimuth turned by `deg` (the DAI camera rotation): the
/// footprint turns about z as the 2D pane turns on screen — the projection's
/// azimuth rotates the x / y plane in the same sense as `rotate_around`.
fn turned(mut cam: sf::Camera, deg: f32) -> sf::Camera {
    if deg != 0.0 {
        cam.az = (cam.az + deg).rem_euclid(360.0);
    }
    cam
}

/// The read-only orbit indicator, top-right: the projected x / y / z axes in a
/// circle, the angles under it.
fn orbit_indicator(
    painter: &egui::Painter,
    proj: &sf::Projector,
    cam: &sf::Camera,
    cell: Rect,
    header_bottom: f32,
) {
    let c = Pos2::new(cell.right() - 10.0 - 32.0, header_bottom + 8.0 + 32.0);
    painter.circle(
        c,
        29.0,
        Color32::from_black_alpha(89),
        Stroke::new(1.0, Color32::from_gray(0x44)),
    );
    let font = FontId::monospace(9.0);
    let [ax, ay, az] = proj.axes();
    for (dir, name, col) in [
        (ax, "x", Color32::from_gray(0xbd)),
        (ay, "y", Color32::from_gray(0x8a)),
        (az, "z", Color32::from_gray(0xe8)),
    ] {
        let end = c + dir * 22.0;
        painter.line_segment([c, end], Stroke::new(1.5, col));
        let n = if dir.length() > 0.01 {
            dir.normalized()
        } else {
            Vec2::new(1.0, 0.0)
        };
        painter.text(
            end + n * 6.0,
            Align2::CENTER_CENTER,
            name,
            font.clone(),
            col,
        );
    }
    painter.text(
        Pos2::new(c.x, c.y + 33.0),
        Align2::CENTER_TOP,
        format!("az {:.0}° · el {:.0}°", cam.az, cam.el),
        FontId::monospace(10.0),
        MUTED,
    );
}

/// The frame of a pane's bottom-left HUD (the Surface's, the FFT's views).
pub(super) fn hud_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(20, 20, 20, 224))
        .stroke(Stroke::new(1.0, Color32::from_gray(0x3a)))
        .inner_margin(egui::Margin::symmetric(8, 5))
}

/// The floating HUD (bottom-left): the Z slider and readout, the grid factor,
/// the cell value (`Mean | Max | Min`), *Centre on mean* and Reset — just
/// Reset in a narrow pane. Returns whether the grid or cells changed (the
/// next update rebuilds them).
#[allow(clippy::too_many_arguments)]
fn hud(
    ctx: &egui::Context,
    pane_id: u64,
    pos: Pos2,
    cell: Rect,
    narrow: bool,
    opts: &mut sf::SurfaceOpts,
    cam: &mut sf::Camera,
    factor: Option<(usize, usize)>,
) -> bool {
    let mut grid_changed = false;
    egui::Area::new(Id::unique(("surface_hud", pane_id)))
        .fade_in(false)
        .order(egui::Order::Foreground)
        .movable(false)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos)
        .constrain_to(cell)
        .show(ctx, |ui| {
            hud_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let sep = |ui: &mut egui::Ui| {
                        ui.add_space(2.0);
                        ui.separator();
                        ui.add_space(2.0);
                    };
                    if !narrow {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.label("Z");
                        ui.spacing_mut().slider_width = 90.0;
                        ui.add(egui::Slider::new(&mut cam.z, sf::Z_RANGE).show_value(false));
                        ui.label(egui::RichText::new(format!("×{:.2}", cam.z)).monospace());
                        ui.add_space(4.0);
                        if ui
                            .selectable_label(opts.inverted, t!("surface.invert"))
                            .on_hover_text(t!("surface.invert_hover"))
                            .clicked()
                        {
                            opts.inverted = !opts.inverted;
                            grid_changed = true;
                        }
                        sep(ui);
                        ui.label(t!("surface.grid"));
                        // A slider over the powers of two, 1/1 → 1/32: the
                        // grid shown (Auto's too) until it is moved. Steps
                        // finer than the frame allows are cut off.
                        if let Some((f, finest)) = factor {
                            let at = |f: usize| sf::FACTORS.iter().position(|&x| x == f);
                            let lo = at(finest).unwrap_or(0);
                            let hi = sf::FACTORS.len() - 1;
                            let mut k = at(f).unwrap_or(hi).clamp(lo, hi);
                            ui.spacing_mut().slider_width = 80.0;
                            let r = ui
                                .add_enabled(
                                    lo < hi,
                                    egui::Slider::new(&mut k, lo..=hi).show_value(false),
                                )
                                .on_hover_text(t!("surface.grid_hover"));
                            if r.changed() {
                                opts.grid = GridSel::Fixed(sf::FACTORS[k]);
                                grid_changed = true;
                            }
                            let shown = sf::FACTORS[k];
                            ui.label(egui::RichText::new(format!("1/{shown}")).monospace());
                        }
                        sep(ui);
                        for v in CellValue::ALL {
                            let r = ui.selectable_value(&mut opts.cell, v, t!(v.label_key()));
                            if r.changed() {
                                grid_changed = true;
                            }
                        }
                        sep(ui);
                        if ui
                            .selectable_label(opts.centred, t!("surface.centre"))
                            .on_hover_text(t!("surface.centre_hover"))
                            .clicked()
                        {
                            opts.centred = !opts.centred;
                            grid_changed = true;
                        }
                        sep(ui);
                    }
                    if ui.button(t!("surface.reset")).clicked() {
                        cam.reset();
                    }
                });
            });
        });
    grid_changed
}

/// What frames the surface (`proj` fitted to `geom`), without the surface or
/// the zone: what goes under it — the base plate and the value axis — and what
/// goes over it — the plate's front edges and the axis labels. It depends on
/// the camera, the fit and the frame size, never on the heights.
fn frame_shapes(
    text: &TextShape<'_>,
    geom: &sf::Geom,
    proj: &sf::Projector,
) -> (Vec<egui::Shape>, Vec<egui::Shape>) {
    let mut out = Vec::new();
    let corners = sf::plate(geom);
    let base: Vec<Pos2> = corners
        .iter()
        .map(|c| proj.project(c[0], c[1], 0.0))
        .collect();
    let depth: Vec<f32> = corners.iter().map(|c| proj.depth(c[0], c[1])).collect();
    let far = (0..4)
        .min_by(|&a, &b| depth[a].total_cmp(&depth[b]))
        .unwrap();
    let near = (0..4)
        .max_by(|&a, &b| depth[a].total_cmp(&depth[b]))
        .unwrap();
    let line = |pts: [Pos2; 2], c: Color32| egui::Shape::line_segment(pts, Stroke::new(1.0, c));

    // The plate is the z = 0 plane: the minimum, or — centred — the mean,
    // which the surface crosses. An outline only when centred (a fill
    // would hide what lies below it) or seen from below (drawn first, a
    // fill could not hide the surface above it, as it should).
    let fill = if proj.h_min < 0.0 || proj.is_below() {
        Color32::TRANSPARENT
    } else {
        PLATE_FILL
    };
    out.push(egui::Shape::convex_polygon(
        base.clone(),
        fill,
        Stroke::new(1.0, PLATE_EDGE),
    ));
    // The value axis at the far corner, behind everything, over the whole
    // height range (0 → 100 %, or −100 → 100 % centred), ticked by quarters.
    let [fx, fy] = corners[far];
    let (lo, hi) = (proj.h_min * proj.zw, proj.zw);
    out.push(line(
        [proj.project(fx, fy, lo), proj.project(fx, fy, hi)],
        AXIS,
    ));
    let ticks = if proj.h_min < 0.0 { 8 } else { 4 };
    for k in 1..=ticks {
        let z = lo + (hi - lo) * k as f32 / ticks as f32;
        let p = proj.project(fx, fy, z);
        out.push(line([p, p + Vec2::new(14.0, 5.0)], AXIS));
    }

    let mut over = Vec::new();

    // The plate's two front edges, over the surface.
    let (prev, next) = ((near + 3) % 4, (near + 1) % 4);
    for k in [prev, next] {
        over.push(line([base[near], base[k]], FRONT_EDGE));
    }
    // Edges 0-1 and 2-3 run along x; 1-2 and 3-0 along y.
    let along_x = |a: usize, b: usize| {
        let (lo, hi) = (a.min(b), a.max(b));
        hi == lo + 1 && lo % 2 == 0
    };
    let (x_end, y_end) = if along_x(near, next) {
        (next, prev)
    } else {
        (prev, next)
    };
    let font = FontId::monospace(10.0);
    let mid = |k: usize| base[near] + (base[k] - base[near]) / 2.0;
    let x_mid = mid(x_end);
    over.push(text(
        x_mid + Vec2::new(0.0, 8.0),
        Align2::CENTER_TOP,
        format!("x · {} px", sf::group(geom.size[0])),
        font.clone(),
    ));
    let y_mid = mid(y_end);
    let centre = base.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / 4.0;
    let (off, align) = if y_mid.x >= centre.x {
        (Vec2::new(8.0, 4.0), Align2::LEFT_TOP)
    } else {
        (Vec2::new(-8.0, 4.0), Align2::RIGHT_TOP)
    };
    over.push(text(
        y_mid + off,
        align,
        format!("y · {} px", sf::group(geom.size[1])),
        font,
    ));

    (out, over)
}

/// The stats zone draped over the surface (`sf::drape`), as a line.
fn zone_line(pts: Vec<Pos2>) -> Option<egui::Shape> {
    (pts.len() > 1).then(|| egui::Shape::line(pts, Stroke::new(1.4, ZONE)))
}

/// Makes a label's shape: `(anchor, align, text, font)`.
type TextShape<'a> = dyn Fn(Pos2, Align2, String, FontId) -> egui::Shape + 'a;

/// Labels laid out by `painter`'s fonts, in the muted label colour.
fn laid_out(painter: &egui::Painter) -> impl Fn(Pos2, Align2, String, FontId) -> egui::Shape + '_ {
    move |pos, align, s, font| {
        let g = painter.layout_no_wrap(s, font, MUTED);
        let at = align.anchor_size(pos, g.size()).min;
        egui::Shape::galley(at, g, MUTED)
    }
}

/// Project the cells for `cam` in `plot` and build the mesh (every
/// `stride`-th point; none for 0 — the points alone): one cache entry, keyed
/// `key`.
fn mesh_cache(
    geom: &sf::Geom,
    cells: &sf::Cells,
    cam: &sf::Camera,
    plot: Rect,
    centred: bool,
    stride: usize,
    key: u64,
) -> MeshCache {
    let proj = sf::Projector::new(cam, plot, geom.size, centred);
    // Both run row-parallel on the CPU pool.
    let (projected, mesh) = crate::cpu::install(|| {
        let projected = sf::project_grid(geom, cells, &proj, cam.az);
        let mesh = if stride == 0 {
            egui::Mesh::default()
        } else {
            sf::build_mesh(geom, cells, &projected, &proj, stride)
        };
        (projected, mesh)
    });
    MeshCache {
        key,
        mesh: Arc::new(mesh),
        projected,
        proj,
        plot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The zone a Surface drapes covers the pixels its source pane shows it
    /// over: the rectangle itself on an unturned pane, its corners turned
    /// back about the image centre on a turned one — as `rot_screen_to_img`
    /// reads them.
    #[test]
    fn the_draped_zone_follows_the_source_orientation() {
        let zone = Rect::from_min_max(Pos2::new(2.0, 1.0), Pos2::new(6.0, 3.0));
        let plain = zone_quad(Orient::default(), [8, 4], zone);
        assert_eq!(
            plain,
            [
                zone.left_top(),
                zone.right_top(),
                zone.right_bottom(),
                zone.left_bottom()
            ]
        );
        let o = Orient::compose([false; 2], 0.3, 0.2);
        let c = Pos2::new(4.0, 2.0);
        for (q, p) in zone_quad(o, [8, 4], zone).into_iter().zip(plain) {
            // Shown where the zone's corner is drawn: back on the plain rect.
            let shown = o.apply(q, c);
            assert!((shown - p).length() < 1e-4, "{shown:?} vs {p:?}");
        }
    }
}
