//! The central image area: grid / single / A-B wipe drawing, pan & zoom,
//! ctrl-drag reorder, per-pane header/footer, and the export-region overlay.

mod ab;
mod chrome;
mod compare;
pub(in crate::app) use compare::{
    draw_line_plot_styled, media_table, media_table_height, LineStyle, MediaColumns, MediaRow,
    XAxis, XUnit,
};
mod compute_ui;
mod hist_lut;
mod lens;
pub(crate) use hist_lut::LutState;
pub(in crate::app) use lens::LENS_DEFAULT;
mod line_profile;
mod op_params_panel;
pub(crate) use op_params_panel::OpPanel;
mod options_popup;
mod probe_graph;
/// The image-space bounding box of an `img`-pixel image turned by `theta`
/// (radians) about its centre — what a turned pane shows of it.
pub(in crate::app) fn turned_bounds(img: [usize; 2], theta: f32) -> Rect {
    let r = crate::view::image_bounds(img);
    if theta == 0.0 {
        return r;
    }
    let (sin, cos) = theta.sin_cos();
    let half = Vec2::new(
        (r.width() * cos).abs() + (r.height() * sin).abs(),
        (r.width() * sin).abs() + (r.height() * cos).abs(),
    ) / 2.0;
    Rect::from_center_size(r.center(), half * 2.0)
}

#[cfg(test)]
pub(super) use options_popup::TRANSFORM_WINDOW;
mod region_edit;
mod region_stats;
mod surface_ui;
mod transform;

pub(in crate::app) use probe_graph::{legend_height, FrameGraph, Legend};
pub(in crate::app) use region_edit::EditTarget;
pub(in crate::app) use region_stats::draw_zone_marker;
pub(in crate::app) use transform::*;

use super::*;

/// The floating areas a pane owns. They move with the pane while it is
/// reordered (`shift_pane_areas`), so a new per-pane `Area` takes its id from
/// here ([`PaneArea::id`]) — then it can't be left out of the move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum PaneArea {
    /// A Compute pane's form, or its status line once computed.
    ComputeCtrl,
    /// The FFT's view picker.
    FftHud,
    /// The Surface's options.
    SurfaceHud,
}

impl PaneArea {
    const ALL: [PaneArea; 3] = [
        PaneArea::ComputeCtrl,
        PaneArea::FftHud,
        PaneArea::SurfaceHud,
    ];

    /// The `Area` id of this area on the pane `pane_id`.
    pub(super) fn id(self, pane_id: u64) -> Id {
        Id::unique((self, pane_id))
    }
}

/// A pane's bottom-left HUD `Area` (the Surface's options, the FFT's views),
/// anchored at `pos` and kept inside `cell`, drawn in the HUD frame.
pub(super) fn pane_hud<R>(
    ctx: &egui::Context,
    area: PaneArea,
    pane_id: u64,
    cell: Rect,
    pos: Pos2,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Area::new(area.id(pane_id))
        .fade_in(false)
        .order(egui::Order::Foreground)
        .movable(false)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(pos)
        .constrain_to(cell)
        .show(ctx, |ui| surface_ui::hud_frame().show(ui, add).inner)
        .inner
}

impl CimApp {
    pub(super) fn draw_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let window = ui.available_rect_before_wrap();
        let mut area = window;
        // While the UI-hidden overlay is up, lay out in the screen rect the
        // images had before it, so they sit on the same pixels in either window;
        // in the overlay the panes still paint out to its edges (`bleed`), over
        // the strips this window does not cover (title bar, taskbar).
        self.bleed = None;
        if let Some(pinned) = self.chrome_fullscreen {
            let origin = ctx.input(|i| i.viewport().inner_rect.map(|r| r.min.to_vec2()));
            area = pinned.translate(-origin.unwrap_or_default());
            self.bleed = Some((area, window));
        }
        // The windows docked on the sides take theirs; the panes get the rest.
        self.lay_out_sides(ctx, area);
        // A panel in the view picked up or dropped: lay this frame out with it.
        self.drive_panel_drag(ctx);
        // With panels in the view, a Single or A/B view (or a grid's hint)
        // takes its own cell among theirs (`dock`).
        let area = self.main_area();
        // A panel being dragged across the view: the view's items, the held
        // panel's slot, where it is drawn and the slot it would land in.
        let slots = self.view_slots();
        let panel_drag = self.panel_drag_preview(ctx, &slots);
        // Recomputed below from whichever pane the cursor is over; the panes then
        // replicate it (red dot + per-pane pixel value).
        self.cursor_img = None;
        self.cursor_pane = None;
        self.lens_at = None;
        // The stats region's size box goes on the first pane drawn this pass.
        self.stats_edit.box_drawn = false;

        if self.panes.is_empty() {
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                t!("canvas.empty"),
                FontId::proportional(18.0),
                TEXT_DEFAULT,
            );
            return;
        }

        // No pane reads the cursor while a panel is held: the pictures are not
        // where their cells are.
        let hover = ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|_| panel_drag.is_none() && !self.side_drag.is_some_and(|d| d.from_view));
        // Place the views waiting for it (first draw at x1, or a Fit) now that
        // every displayed pane's cell is known.
        let shown: Vec<(usize, Rect, bool)> = match self.mode {
            Mode::Single => vec![(self.current.min(self.panes.len() - 1), area, true)],
            Mode::Grid => {
                let vis = self.visible_indices();
                self.grid_cells(&vis, area)
                    .into_iter()
                    .map(|(i, cell)| (i, cell, true))
                    .collect()
            }
            Mode::Ab => {
                let n = self.panes.len();
                let (a, b) = (self.slot_a.min(n - 1), self.slot_b.min(n - 1));
                vec![(a, area, false), (b, area, false)]
            }
        };
        self.place_views(&shown);
        match self.mode {
            Mode::Single => {
                let idx = self.current.min(self.panes.len() - 1);
                self.cursor_img =
                    hover.and_then(|p| self.hover_img_pos(idx, area, self.bleed(area), p));
                self.cursor_pane = self.cursor_img.map(|_| idx);
                if let Some(p) = hover {
                    self.set_lens_at(idx, area, self.bleed(area), p);
                }
                let start = shapes_mark(ui);
                self.draw_pane(ui, ctx, idx, area);
                self.glide_main(ui, ctx, &slots, panel_drag, start, &[idx]);
            }
            Mode::Grid => {
                let vis = self.visible_indices();
                if vis.is_empty() {
                    ui.painter().text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        t!("canvas.all_hidden"),
                        FontId::proportional(16.0),
                        TEXT_DEFAULT,
                    );
                    return;
                }
                let cells = self.grid_cells(&vis, area);
                // A Ctrl-drag in progress: the held pane, where it is drawn and
                // the slot it would land in.
                let drag = self.pane_drag(ctx, &cells);
                // The cursor's image position comes from whichever cell it's over
                // (none while a pane is held: the pictures are not where their
                // cells are).
                if let Some(p) = hover.filter(|_| drag.is_none()) {
                    for &(idx, cell) in &cells {
                        if let Some(ci) = self.hover_img_pos(idx, cell, self.bleed(cell), p) {
                            self.cursor_img = Some(ci);
                            self.cursor_pane = Some(idx);
                            break;
                        }
                    }
                    for &(idx, cell) in &cells {
                        self.set_lens_at(idx, cell, self.bleed(cell), p);
                    }
                }
                // Where each pane's picture goes: under the pointer while held,
                // else to the cell the drop would give it (a pane's drop, or a
                // panel's among every item), gliding; after a drop, gliding
                // into place.
                let now = ctx.input(|i| i.time);
                let settle = if now < self.drag_settle { GLIDE } else { 0.0 };
                let moves: Vec<(Pos2, f32)> = cells
                    .iter()
                    .enumerate()
                    .map(|(k, &(idx, cell))| match (drag, panel_drag) {
                        (Some((from, at, _)), _) if k == from => (at, 0.0),
                        (Some((from, _, to)), _) => (cells[preview_slot(k, from, to)].1.min, GLIDE),
                        (None, Some((from, _, to))) => {
                            let i = slots
                                .iter()
                                .position(|(s, _)| *s == Slot::Pane(idx))
                                .unwrap_or(from);
                            (slots[preview_slot(i, from, to)].1.min, GLIDE)
                        }
                        (None, None) => (cell.min, settle),
                    })
                    .collect();
                let open = drag
                    .map(|(_, _, to)| cells[to].1)
                    .or(panel_drag.map(|(_, _, to)| slots[to].1));
                let held = drag.map(|(from, ..)| from);
                self.draw_grid_panes(ui, ctx, &cells, &moves, held, open);
                self.finish_reorder(ctx, &cells, drag);
            }
            Mode::Ab => {
                let start = shapes_mark(ui);
                self.draw_ab(ui, ctx, area);
                let n = self.panes.len();
                let sides = [self.slot_a.min(n - 1), self.slot_b.min(n - 1)];
                self.glide_main(ui, ctx, &slots, panel_drag, start, &sides);
            }
        }

        // A window held to dock on a side: the edges, its slot, the hint;
        // else the seams that resize the sides.
        self.draw_side_docks(ui, ctx);

        self.region_overlay(ui, ctx, area);

        // A precise crosshair while a right-drag shape is being drawn: a stats
        // zone, a new profile line, or the export crop (whose selection mode
        // shows it over the image before the press, too).
        let drawing = self.region_sel.pane.is_some()
            || matches!(self.line_sel.grab, Some(LineGrab::New(_)))
            || (self.export.selecting && hover.is_some_and(|p| area.contains(p)));
        if drawing {
            ctx.set_cursor_image(Some(precise_cursor()));
        }

        // The magnifying glass, over everything the panes drew, on each pane
        // with its own mapping (A/B: each side in its half).
        let lensed: Vec<(usize, Rect, Rect)> = match self.mode {
            Mode::Ab => {
                let n = self.panes.len();
                let split_x = area.min.x + self.ab_split.clamp(0.02, 0.98) * area.width();
                let (a, b) = (self.slot_a.min(n - 1), self.slot_b.min(n - 1));
                vec![
                    (
                        a,
                        area,
                        Rect::from_min_max(area.min, Pos2::new(split_x, area.max.y)),
                    ),
                    (
                        b,
                        area,
                        Rect::from_min_max(Pos2::new(split_x, area.min.y), area.max),
                    ),
                ]
            }
            _ => shown.iter().map(|&(i, cell, _)| (i, cell, cell)).collect(),
        };
        self.draw_lens(ui, ctx, &lensed, !drawing);
    }

    /// Apply the pending placement (x1 on first draw, or the Fit command) of
    /// every view `shown` draws, each entry a pane, its cell and whether it has
    /// a header. A view is placed against every pane it is drawn in at once:
    /// the shared view — one zoom and centre for all the spatially synced panes —
    /// takes the union of their images, in the part of the cells the bars
    /// (toolbar, pane header, footer, frame bar) leave uncovered in all of them,
    /// so a Fit shows **each** media whole, not just the first one drawn. A
    /// turned pane counts by its turned outline. A Surface pane has no image.
    pub(super) fn place_views(&mut self, shown: &[(usize, Rect, bool)]) {
        let place = |app: &Self, at: &[&(usize, Rect, bool)]| -> Option<(Rect, Rect, Rect)> {
            let mut bounds: Option<Rect> = None;
            let mut room: Option<Rect> = None;
            for &&(i, cell, header) in at {
                let b = turned_bounds(app.disp_size(i), app.pane_orient(i).theta);
                bounds = Some(bounds.map_or(b, |u| u.union(b)));
                // Each cell's clear part, relative to its centre: the view maps
                // every cell about its own centre, so the part clear in all of
                // them is the intersection of these.
                let clear = app
                    .unobscured(cell, header)
                    .translate(-cell.center().to_vec2());
                room = Some(room.map_or(clear, |r| r.intersect(clear)));
            }
            let cell = at.first()?.1;
            let pane = Rect::from_center_size(Pos2::ZERO, cell.size());
            Some((bounds?, pane, room?))
        };
        let images: Vec<&(usize, Rect, bool)> = shown
            .iter()
            .filter(|(i, ..)| !self.is_surface(*i))
            .collect();
        if self.shared_view.needs_fit {
            let synced: Vec<_> = images
                .iter()
                .copied()
                .filter(|(i, ..)| self.panes[*i].sync_spatial)
                .collect();
            if let Some((b, pane, room)) = place(self, &synced) {
                self.shared_view.place_bounds_within(b, pane, room);
            }
        }
        for &&(i, cell, header) in &images {
            if !self.panes[i].sync_spatial && self.panes[i].transform.needs_fit {
                if let Some((b, pane, room)) = place(self, &[&(i, cell, header)]) {
                    self.panes[i].transform.place_bounds_within(b, pane, room);
                }
            }
        }
    }

    /// Draw / edit the export region rectangle over the view.
    ///
    /// Selection is done in Single view (forced while `selecting_region`): the
    /// screen drag is converted to IMAGE space on release, so the same crop
    /// applies to every pane of the comparison afterwards.
    pub(super) fn region_overlay(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, area: Rect) {
        if !self.export.show || self.panes.is_empty() {
            // A resize / move cut short by the panel closing is dropped, not
            // committed.
            self.export.edit.resize = None;
            self.export.edit.grab = None;
            return;
        }

        if self.export.selecting {
            // The crop is dragged with the **right** button, so the left button
            // stays free to pan/zoom around the image while choosing it (the pane
            // interaction handles that). Edge-detect the secondary button like the
            // stats region rather than a competing full-area drag interact.
            let down = ctx.input(|i| i.pointer.secondary_down());
            let pos = ctx.input(|i| i.pointer.interact_pos());
            if down {
                if self.export.sel_start.is_none() {
                    // Begin only if the press starts inside the view.
                    self.export.sel_start = pos.filter(|p| area.contains(*p));
                }
                if let (Some(s), Some(c)) = (self.export.sel_start, pos) {
                    self.export.sel_rect = Some(Rect::from_two_pos(s, c).intersect(area));
                }
            } else if self.export.sel_start.is_some() {
                // Right button released: finalize (a near-zero drag clears it).
                self.export.selecting = false;
                self.export.sel_start = None;
                self.export.region = self
                    .export
                    .sel_rect
                    .take()
                    .filter(|r| r.size().length() >= MIN_DRAG_PX)
                    .and_then(|r| self.screen_rect_to_image(r, area));
                if let Some(m) = self.export.pre_select_mode.take() {
                    self.mode = m;
                }
            }
            if let Some(r) = self.export.sel_rect {
                dim_outside(&ui.painter_at(area), area, r);
            }
            // The Export panel is hidden while choosing (`draw_export`), so say
            // how here, at the top of the view.
            let painter = ui.painter_at(area);
            let galley = painter.layout_no_wrap(
                t!("export.select_hint").into_owned(),
                FontId::proportional(14.0),
                TEXT_DEFAULT,
            );
            let pos = Pos2::new(area.center().x - galley.size().x / 2.0, area.top() + 12.0);
            let bg = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(10.0, 6.0));
            painter.rect_filled(bg, 0.0, Color32::from_black_alpha(200));
            painter.galley(pos, galley, TEXT_DEFAULT);
            return;
        }

        // Region chosen: show it on every pane it applies to.
        let Some(reg) = self.export.region else {
            return;
        };
        let panes_areas: Vec<(usize, Rect)> = match self.mode {
            Mode::Single => {
                vec![(self.current.min(self.panes.len() - 1), area)]
            }
            Mode::Grid => self.grid_cells(&self.visible_indices(), area),
            // The wipe shares one image area; both sides are spatially the same
            // place, so pane A's view is representative.
            Mode::Ab => vec![(self.slot_a.min(self.panes.len() - 1), area)],
        };
        let shown = self.export.edit.resize.unwrap_or(reg);
        self.export.edit.box_drawn = false;
        for (idx, img_area) in panes_areas {
            // The region is stored in the pane's *unrotated* view frame (it is
            // aligned to the viewer, not the image — see `select_region_bounds`),
            // so it maps back with the plain view: an axis-aligned screen rect,
            // exactly the rectangle the user dragged. The pane's rotation is
            // applied downstream by the export's `unrotate`, not here.
            let v = self.view_ref(idx);
            let full = Rect::from_two_pos(
                v.img_to_screen(shown.min.to_vec2(), img_area),
                v.img_to_screen(shown.max.to_vec2(), img_area),
            );
            let r = full.intersect(img_area);
            if r.is_positive() {
                dim_outside(&ui.painter_at(img_area), img_area, r);
            }
            self.region_edit(ui, EditTarget::Export, idx, img_area, img_area, full);
        }
    }

    /// The grid's panes, each laid out (and interacting) in its own cell.
    /// While one is held (`drag`: its slot, where it is drawn, the slot it
    /// would land in) the pictures move as if it were dropped: the others glide
    /// to the cells the drop would give them, the held one follows the pointer
    /// over them, outlined, and the cell it lands in stays open. After the drop
    /// they glide into place. Only the painted shapes move (see
    /// `util::shift_shapes`), so each pane's `cell` — what its renders are sized
    /// against — stays its real one.
    fn draw_grid_panes(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        cells: &[(usize, Rect)],
        moves: &[(Pos2, f32)],
        held: Option<usize>,
        open: Option<Rect>,
    ) {
        if let Some(slot) = open {
            paint_open_slot(ui, slot, self.pane_bg());
        }
        let layer = ui.layer_id();
        let mut lifted = None;
        // Every pane's input first: a view several share is then where this
        // frame's pan or zoom left it for all of them when they paint.
        let inputs: Vec<Option<PaneInput>> = cells
            .iter()
            .map(|&(idx, cell)| self.pane_input(ui, ctx, idx, cell))
            .collect();
        for (k, (&(idx, cell), input)) in cells.iter().zip(inputs).enumerate() {
            let start = shapes_mark(ui);
            self.paint_pane(ui, ctx, idx, cell, input);
            let end = shapes_mark(ui);
            let (target, time) = moves[k];
            let at = glide_to(
                ctx,
                Id::unique(("pane_glide", self.panes[idx].id)),
                target,
                time,
            );
            let offset = at - cell.min;
            let is_held = held == Some(k);
            self.shift_pane_areas(ctx, idx, offset, is_held);
            if is_held {
                lifted = Some((start, end, offset, cell));
            } else {
                shift_shapes(ctx, layer, start, end, offset, false);
            }
        }
        if let Some((start, end, offset, cell)) = lifted {
            shift_shapes(ctx, layer, start, end, offset, true);
            reorder::paint_held_outline(ui.painter(), cell.translate(offset).shrink(1.0));
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
    }

    /// The single view's picture (pane `panes` — A/B has two — painted from
    /// shape `start` on), moved out of the way of a panel dragged across the
    /// view: gliding to the cell the drop would give it, and into place after
    /// the drop. Its input stays where its cell really is, as a pane's does.
    pub(super) fn glide_main(
        &self,
        ui: &egui::Ui,
        ctx: &egui::Context,
        slots: &[(Slot, Rect)],
        panel_drag: Option<(usize, Pos2, usize)>,
        start: egui::layers::ShapeIdx,
        panes: &[usize],
    ) {
        let Some(k) = slots.iter().position(|(s, _)| *s == Slot::Main) else {
            return;
        };
        let cell = slots[k].1;
        let (target, time) = match panel_drag {
            Some((from, _, to)) => {
                paint_open_slot_under(ui, start, slots[to].1, self.pane_bg());
                (slots[preview_slot(k, from, to)].1.min, GLIDE)
            }
            None if ctx.input(|i| i.time) < self.drag_settle => (cell.min, GLIDE),
            None => (cell.min, 0.0),
        };
        let at = glide_to(ctx, Id::unique("main_glide"), target, time);
        let offset = at - cell.min;
        if offset == Vec2::ZERO {
            return;
        }
        let end = shapes_mark(ui);
        shift_shapes(ctx, ui.layer_id(), start, end, offset, false);
        for &idx in panes {
            self.shift_pane_areas(ctx, idx, offset, false);
        }
    }

    /// Move pane `idx`'s own floating areas — a Compute pane's form or status,
    /// the FFT and Surface HUDs — with its picture, by `offset` (`held`: also
    /// over the other panes' areas). Their input stays where the pane really is,
    /// as the pane's does.
    fn shift_pane_areas(&self, ctx: &egui::Context, idx: usize, offset: Vec2, held: bool) {
        if offset == Vec2::ZERO && !held {
            return;
        }
        let id = self.panes[idx].id;
        let shift = egui::emath::TSTransform::from_translation(offset);
        for area in PaneArea::ALL {
            let layer = egui::LayerId::new(egui::Order::Foreground, area.id(id));
            ctx.transform_layer_shapes(layer, shift);
            if held {
                ctx.move_to_top(layer);
            }
        }
    }

    /// The Ctrl-drag in progress over the grid `cells`: the held pane's slot,
    /// where its picture goes (under the pointer, kept inside the grid) and the
    /// slot it would land in (the cell nearest its middle).
    fn pane_drag(
        &self,
        ctx: &egui::Context,
        cells: &[(usize, Rect)],
    ) -> Option<(usize, Pos2, usize)> {
        let src = self.drag_src?;
        let from = cells.iter().position(|&(i, _)| i == src)?;
        let rects: Vec<Rect> = cells.iter().map(|&(_, r)| r).collect();
        let (at, to) = reorder::grid_drag(&rects, from, ctx.pointer_latest_pos()?, self.drag_grab)?;
        Some((from, at, to))
    }

    /// Start a Ctrl-drag of pane `idx`, held where the pointer is in `cell`.
    pub(super) fn start_pane_drag(&mut self, ctx: &egui::Context, idx: usize, cell: Rect) {
        self.drag_src = Some(idx);
        self.drag_grab = ctx
            .pointer_interact_pos()
            .map_or(Vec2::ZERO, |p| p - cell.min);
    }

    /// On release, move the held pane to the slot it was shown landing in
    /// (`remove` then `insert`: the others shift, as the drag showed them).
    pub(super) fn finish_reorder(
        &mut self,
        ctx: &egui::Context,
        cells: &[(usize, Rect)],
        drag: Option<(usize, Pos2, usize)>,
    ) {
        if self.drag_src.is_none() || !ctx.input(|i| i.pointer.any_released()) {
            return;
        }
        if let Some((from, _, to)) = drag.filter(|&(from, _, to)| from != to) {
            let (src, dst) = (cells[from].0, cells[to].0);
            let p = self.panes.remove(src);
            self.panes.insert(dst, p);
            remap_move(&mut self.current, src, dst);
            if let Some(p) = &mut self.pending_current {
                remap_move(p, src, dst);
            }
            remap_move(&mut self.control, src, dst);
            remap_move(&mut self.slot_a, src, dst);
            remap_move(&mut self.slot_b, src, dst);
        }
        self.drag_src = None;
        self.drag_settle = ctx.input(|i| i.time) + GLIDE as f64;
    }

    /// Where a pane laid out in `cell` may paint: `cell`, with each side that
    /// lies on the layout area's edge pushed out to the window's while the
    /// UI-hidden fullscreen pins the layout (`bleed`), so the image also shows
    /// in the strips that fullscreen gained.
    pub(super) fn bleed(&self, cell: Rect) -> Rect {
        let Some((layout, window)) = self.bleed else {
            return cell;
        };
        let at = |a: f32, b: f32| (a - b).abs() < 0.5;
        let mut r = cell;
        if at(r.min.x, layout.min.x) {
            r.min.x = r.min.x.min(window.min.x);
        }
        if at(r.max.x, layout.max.x) {
            r.max.x = r.max.x.max(window.max.x);
        }
        if at(r.min.y, layout.min.y) {
            r.min.y = r.min.y.min(window.min.y);
        }
        if at(r.max.y, layout.max.y) {
            r.max.y = r.max.y.max(window.max.y);
        }
        r
    }

    /// Pane `idx` in `cell`: its input, then its picture with the view the
    /// input left.
    pub(super) fn draw_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        cell: Rect,
    ) {
        let input = self.pane_input(ui, ctx, idx, cell);
        self.paint_pane(ui, ctx, idx, cell, input);
    }

    /// Pane `idx`'s input in `cell` — pan, zoom, rotation, a reorder or a tool
    /// starting, a click selecting it — painting nothing; `None` for a Surface
    /// pane, whose input is its drawing's. The grid runs every pane's before
    /// painting any, so panes sharing a view all paint the one this frame's
    /// input left: painted in turn, a pane before the one dragged showed the
    /// view a frame behind it.
    pub(super) fn pane_input(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        cell: Rect,
    ) -> Option<PaneInput> {
        // The image fills the whole cell; the header/footer bars float over its
        // top/bottom strips (when shown), so hiding them never moves the image.
        let img_area = cell;
        // Layout is authoritative here; the adaptive-render staging reads it a
        // frame later (see `Pane::cell`) to size its region against the viewport.
        self.panes[idx].cell = img_area;
        // A computed Surface pane is a 3D view, not an image: it has its own
        // drawing and input (canvas/surface_ui.rs).
        if self.is_surface(idx) {
            return None;
        }

        // Interaction: left-drag pans and the wheel zooms — allowed even while
        // choosing an export crop, so the user can move around the image first
        // (the crop itself is a right-drag, handled in `region_overlay`).
        // Ctrl-drag reorder, click-to-focus and the right-drag stats region are
        // suppressed during crop selection (the right button drives the crop).
        let resp = ui.interact(
            self.bleed(img_area),
            Id::unique(("pane", idx)),
            Sense::click_and_drag(),
        );
        let ctrl = ctx.input(|i| i.modifiers.ctrl);
        let alt = ctx.input(|i| i.modifiers.alt);
        // The header and footer bars float over the cell's top/bottom strips —
        // pushed clear of any full-width global bar covering that window edge
        // (`chrome_insets`), so a top-row header sits below the toolbar and a
        // bottom-row footer above the frame bar rather than under them.
        let (top_in, bot_in) = self.chrome_insets(cell);
        let header_strip = Rect::from_min_size(
            Pos2::new(cell.min.x, cell.min.y + top_in),
            Vec2::new(cell.width(), HEADER_H),
        );
        let footer_strip = Rect::from_min_max(
            Pos2::new(cell.min.x, cell.max.y - bot_in - FOOTER_H),
            Pos2::new(cell.max.x, cell.max.y - bot_in),
        );
        // While the cursor is over either shown bar, the bar owns the input —
        // don't let the pane zoom/rotate/reorder/focus underneath it. (An
        // in-progress pan started lower down still continues; only new
        // interactions are suppressed here.)
        let over_chrome = self.show_chrome
            && ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| header_strip.contains(p) || footer_strip.contains(p));
        // Over a bar the cursor is the bar's, so no lens.
        if over_chrome && self.lens_at.is_some_and(|(i, ..)| i == idx) {
            self.lens_at = None;
        }
        // The wheel goes by where the pointer is, not by `hovered`: the zone's
        // move / resize handles and its chip are widgets over the pane, which
        // take its hover, so the wheel did nothing inside a zone.
        if (resp.hovered() || ui.rect_contains_pointer(self.bleed(img_area))) && !over_chrome {
            let scroll = wheel_delta(ctx);
            if scroll != 0.0 {
                // Ctrl / Shift + wheel scrubs the sequence instead of zooming —
                // the next/prev-frame stepping, on the transport's timeline (the
                // focused pane's own when it is temporally unsynced). Alt +
                // wheel sizes the Pipette's probe.
                if alt && self.tool == Tool::Pipette {
                    self.probe_wheel(scroll);
                } else if self.wheel_scrub(scroll, ctx) {
                } else if self.lens.is_some() {
                    // The lens' magnification, not the view's.
                    self.lens_wheel(scroll, zoom_speed(ctx));
                } else {
                    let anchor = ctx
                        .input(|i| i.pointer.hover_pos())
                        .unwrap_or(img_area.center());
                    let speed = zoom_speed(ctx);
                    self.view_mut(idx)
                        .zoom_at((scroll * speed).exp(), anchor, img_area);
                }
            }
        }
        // Alt + primary drag rotates the pane about its image centre (à la
        // Photoshop): the pane follows the cursor's angle around the pivot.
        if !self.export.selecting && !over_chrome && resp.drag_started_by(PointerButton::Primary) {
            if alt {
                let rect = self.view_ref(idx).image_rect(self.disp_size(idx), img_area);
                let pivot = rect.center();
                if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                    let ang = (p - pivot).angle();
                    self.rotate_drag = Some((idx, pivot, ang, self.rotation_of(idx)));
                }
            } else if ctrl {
                self.start_pane_drag(ctx, idx, cell);
            }
        }
        if let Some((ridx, pivot, start_ang, start_rot)) = self.rotate_drag {
            if ridx == idx {
                if resp.dragged_by(PointerButton::Primary) {
                    if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                        let delta = ((p - pivot).angle() - start_ang).to_degrees();
                        // Snap to whole degrees; sync across panes when tone-synced.
                        let deg = wrap180((start_rot + delta).round());
                        self.set_rotation(idx, deg);
                    }
                }
                if resp.drag_stopped_by(PointerButton::Primary) {
                    self.rotate_drag = None;
                }
            }
        }
        // The rail's tool takes the left-drag over from the pan, on an image a
        // zone or a line can be drawn on.
        self.tool_start = if over_chrome || self.shows_compute_form(idx) {
            None
        } else {
            self.tool_drag_start(ctx, &resp)
        };
        if self.tool != Tool::Pan && resp.hovered() && !over_chrome && self.lens.is_none() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if resp.dragged_by(PointerButton::Primary)
            && self.drag_src.is_none()
            && self.rotate_drag.is_none()
            && !self.tool_drawing()
        {
            let d = resp.drag_delta();
            self.view_mut(idx).pan(d);
            if d != Vec2::ZERO {
                self.panned_at = ctx.input(|i| i.time);
            }
        }
        if !self.export.selecting && !over_chrome && resp.clicked() {
            self.current = idx;
            self.tool_click(ctx, &resp, idx, img_area);
        }
        Some(PaneInput {
            resp,
            header_strip,
            footer_strip,
            bot_in,
        })
    }

    /// Pane `idx`'s picture in `cell`, after its input (`input`, from
    /// [`Self::pane_input`]): the image, what is drawn over it, its bars.
    pub(super) fn paint_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        cell: Rect,
        input: Option<PaneInput>,
    ) {
        let Some(PaneInput {
            resp,
            header_strip,
            footer_strip,
            bot_in,
        }) = input
        else {
            self.draw_surface_pane(ui, ctx, idx, cell);
            return;
        };
        let img_area = cell;

        // The image is painted after the input, with the view it left: it then
        // moves with the pointer on the same frame as what is drawn over it
        // (layers, probes, the zone), not a frame behind.
        // Textures were staged/committed by `refresh_textures` before drawing; here
        // we just blit the committed one (falling back to a not-yet-committed frame
        // on the very first paint so a pane isn't blank while its siblings load).
        let tex = self.pane_texture(idx);
        let overlay = self.prepare_overlay(ctx, idx);
        let painter = ui.painter_at(self.bleed(img_area));
        painter.rect_filled(painter.clip_rect(), 0.0, self.pane_bg());
        if let Some(id) = tex {
            let v = *self.view_ref(idx);
            let rect = v.image_rect(self.disp_size(idx), img_area);
            let orient = self.pane_orient(idx);
            paint_rotated(&painter, id, rect, orient);
            // The sharp adaptive viewport region, over the (possibly capped)
            // base; the overlay stays on top of both.
            self.paint_region(&painter, idx, img_area, rect.center(), orient);
            // The mask overlay shares the base image's rect (1:1 in image space).
            if let Some(ov) = overlay {
                paint_rotated(&painter, ov, rect, orient);
            }
        }
        // Replicate the shared cursor here (also on the hovered pane, marking the
        // exact pixel under the cursor).
        self.draw_cursor_dot(&painter, idx, img_area, img_area);
        self.draw_probe(&painter, idx, img_area, img_area);
        self.draw_pane_error(ui, idx, img_area);
        self.draw_blank(ui, idx, img_area);

        // Right-drag statistics region (selection + outline + stats panel) — not
        // while a crop selection owns the right button, nor on a Compute pane
        // still showing its form (its image is only a placeholder).
        if !self.export.selecting && !self.shows_compute_form(idx) {
            // The zone's own move area covers the pane's response there: a
            // pointer over it is still over this pane (a window over it isn't).
            let here = resp.hovered()
                || (resp.contains_pointer()
                    && ctx.pointer_hover_pos().and_then(|p| ctx.layer_id_at(p))
                        == Some(ui.layer_id()));
            self.region_overlay_for_pane(ui, ctx, idx, img_area, img_area, here);
            self.line_overlay_for_pane(ui, ctx, idx, img_area, img_area, here);
            self.draw_layers(ui, idx, img_area, img_area, here);
            if !self.blank(idx) {
                self.draw_kept_probes(ui, idx, img_area, img_area);
            }
        }

        // Compute-pane controls (source / kind / recompute, then its status) —
        // floated at the cell's bottom-left (above the footer). Gated on
        // `show_chrome` so the show/hide-all-bars shortcut hides it too (kept
        // separate from the Transformations popup's own toggle).
        if self.panes[idx].compute.is_some() && self.show_chrome {
            // Clear the header by its *bottom* edge, not just its height: a
            // top-row header is pushed down by the toolbar inset, so the height
            // alone would leave the panel under it.
            self.draw_compute_ui(ctx, idx, img_area, header_strip.bottom() - cell.top());
            self.draw_fft_hud(ctx, idx, cell, footer_strip.top());
        }

        // The header and footer bars, floating over the image's top/bottom
        // strips. All chrome hides together (`Action::ToggleChrome`). The
        // Transformations controls are a single global panel (toolbar), not a
        // per-pane popup, so nothing pane-anchored is drawn here.
        if self.show_chrome {
            self.draw_header(ui, idx, header_strip);
            // A footer flush on the frame bar leaves the dividing line to the
            // bar's own border (see `draw_footer`).
            self.draw_footer(ui, idx, footer_strip, bot_in == 0.0);
        }
    }

    /// Pane `idx`'s committed adaptive viewport region — its texture and the
    /// **image-space** rect it covers — or `None` when the pane has none.
    ///
    /// No check on the setting here on purpose. `region_show` is only ever
    /// written by the lock-step commit, in the same breath as the base it
    /// belongs to, so painting it is correct by construction — and *keeping* it
    /// painted across a toggle matters: switching adaptive off re-renders the
    /// base at full resolution, and dropping the region before that lands would
    /// show the `BASE_MAX`-capped base bare for a frame or two. The same commit
    /// that installs the full-resolution base clears this.
    ///
    /// Texel `(ox, oy)` shows source pixel `origin + [ox, oy] * step`, so the
    /// rect is `[origin * step, (origin + dims) * step)`.
    pub(in crate::app) fn region_of(&self, idx: usize) -> Option<(TextureId, Rect)> {
        let k = self.panes[idx].region_show.filter(|_| !self.blank(idx))?;
        let tex = self.work.regions.get(&k)?;
        let s = k.step as f32;
        let rect = Rect::from_min_max(
            Pos2::new(k.origin[0] as f32 * s, k.origin[1] as f32 * s),
            Pos2::new(
                (k.origin[0] + k.dims[0]) as f32 * s,
                (k.origin[1] + k.dims[1]) as f32 * s,
            ),
        );
        Some((tex.id(), rect))
    }

    /// Paint pane `idx`'s adaptive viewport region (if the commit staged one)
    /// over its base texture: the sharp sub-rect at its exact image-space rect,
    /// rotated about the whole image's screen `pivot` (the base rect's centre —
    /// rotating about its own centre would tear it off the base). Shared by the
    /// grid/single pane and the A/B sides so all layouts composite identically.
    fn paint_region(
        &self,
        painter: &egui::Painter,
        idx: usize,
        area: Rect,
        pivot: Pos2,
        orient: Orient,
    ) {
        let Some((tex, img)) = self.region_of(idx) else {
            return;
        };
        let v = self.view_ref(idx);
        let rect = Rect::from_min_max(
            v.img_to_screen(img.min.to_vec2(), area),
            v.img_to_screen(img.max.to_vec2(), area),
        );
        paint_rotated_about(painter, tex, rect, orient, pivot);
    }

    // ---- compute pane controls -------------------------------------------
}

/// What a pane's input hands its painting ([`CimApp::pane_input`]): the
/// pane's response, and where its header and footer bars go.
pub(super) struct PaneInput {
    resp: egui::Response,
    header_strip: Rect,
    footer_strip: Rect,
    /// How far the footer is pushed up by a window-wide bar under it.
    bot_in: f32,
}

/// The slot a held item would land in: left open, tinted and outlined.
fn paint_open_slot(ui: &egui::Ui, slot: Rect, bg: Color32) {
    ui.painter().rect_filled(slot, 0.0, bg);
    reorder::paint_open_slot(ui.painter(), slot);
}

/// [`paint_open_slot`] under what was painted from shape `start` on: the
/// picture that glides away from the slot stays over it.
fn paint_open_slot_under(ui: &egui::Ui, start: egui::layers::ShapeIdx, slot: Rect, bg: Color32) {
    let end = shapes_mark(ui);
    paint_open_slot(ui, slot, bg);
    // Lift the picture back over the slot just painted.
    shift_shapes(ui.ctx(), ui.layer_id(), start, end, Vec2::ZERO, true);
}
