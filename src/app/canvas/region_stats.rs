//! The right-drag statistics region ("zone"): selection input, the committed
//! outline (edited in place like the export crop — `region_edit.rs`: handles
//! and move), its corners turned into brackets while the LUT is computed over
//! it (Local), the right-click menu that switches that, and the Probe panel's
//! **Frame** tab on a zone: the media's zone histograms overlaid
//! (`hist_lut::draw_zone_plot`) and a μ / σ / Δμ / Δσ table against a
//! reference media. The zone lives in image space, so it and its stats
//! replicate across every pane.

use super::hist_lut::{draw_zone_plot, value_labels, PANEL_PLOT_H};
use super::{
    media_table, media_table_height, media_table_hovered, EditTarget, MediaColumns, MediaRow,
};
use crate::app::probes::{add_dashed, Dash};
use crate::app::*;
use crate::histo::{fmt_delta, fmt_value, ZoneAxis};

/// The Local brackets: their stroke, and their arms' longest reach.
const BRACKET_W: f32 = 3.0;
const BRACKET_ARM: f32 = 14.0;
/// A zone narrower or lower than this on screen (a pinned pixel zoomed out)
/// gets a crosshair round it, whose arms reach this far past its gap.
const MARKER_BELOW: f32 = 9.0;
const MARKER_ARM: f32 = 8.0;
/// Below this zoom (screen points per image pixel) a turned zone's staircase
/// blurs into its rectangle, which is drawn instead.
const MIN_STEP_ZOOM: f32 = 2.0;

/// One media's row of the Zone statistics table.
struct ZoneRow {
    idx: usize,
    name: String,
    color: Color32,
    /// `None` while its frame isn't decoded yet (the row shows dashes).
    stats: Option<ZoneStats>,
}

impl CimApp {
    /// Process the right-drag selection for pane `idx` and draw its result: the
    /// live rubber band while dragging on this pane, otherwise the committed
    /// region outline (bracketed while Local). `coord_area` maps screen↔image (the
    /// pane's image area, or the shared A/B image rect); `clip_rect` bounds the
    /// visible side and where a drag may start.
    pub(super) fn region_overlay_for_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        clip_rect: Rect,
        hovered: bool,
    ) {
        self.region_input(ctx, idx, coord_area, clip_rect, hovered);

        // While a new zone is dragged out on this pane, its rubber band over
        // the zone there is (which stays: a drawing is a new probe). A press
        // that hasn't moved yet may be a right-click: it shows nothing.
        let selecting = self.region_sel.pane.is_some();
        if self.region_sel.pane == Some(idx) {
            if let (Some(s), Some(n)) = (self.region_sel.start, self.region_sel.now) {
                if (s - n).length() >= MIN_DRAG_PX {
                    let r = Rect::from_two_pos(s, n).intersect(clip_rect);
                    ui.painter_at(clip_rect).rect_stroke(
                        r,
                        0.0,
                        Stroke::new(1.5_f32, REGION_COL),
                        egui::StrokeKind::Middle,
                    );
                }
            }
        }

        let Some(reg) = self.edit_shown(EditTarget::Stats) else {
            return;
        };

        // The region is stored in the pane's *unrotated* view frame (aligned to
        // the viewer, not the image — see `select_region_bounds`), so it maps
        // back with the plain view as an axis-aligned screen rect, matching the
        // rectangle the user dragged regardless of the pane's rotation.
        let v = self.view_ref(idx);
        let r = Rect::from_two_pos(
            v.img_to_screen(reg.min.to_vec2(), coord_area),
            v.img_to_screen(reg.max.to_vec2(), coord_area),
        )
        .intersect(clip_rect);
        if !r.is_positive() {
            return;
        }
        self.draw_zone_pixels(ui, idx, reg, r, coord_area, clip_rect);

        // Resize / move handles.
        let full = Rect::from_two_pos(
            v.img_to_screen(reg.min.to_vec2(), coord_area),
            v.img_to_screen(reg.max.to_vec2(), coord_area),
        );
        // Too small to see (a pinned pixel, zoomed out): a crosshair marks it.
        if full.width() < MARKER_BELOW || full.height() < MARKER_BELOW {
            // Too small to see: a crosshair marks it.
            draw_zone_marker(&ui.painter_at(clip_rect), full, self.zone_style(idx).0);
        } else if self.panes[idx].region_tone {
            draw_brackets(&ui.painter_at(clip_rect), full, self.zone_style(idx).0);
        }
        if !selecting {
            self.region_edit(ui, EditTarget::Stats, idx, coord_area, clip_rect, full);
        }
    }

    /// The zone's outline on pane `idx`: the edges of the very pixels its
    /// statistics read (`media::Zone::outline`) — a rectangle on an unturned
    /// pane, a staircase turned with the image on a turned one (the probe's
    /// square, whole pixels, a turned square). The rectangle drawn (`r`, square
    /// to the screen) stays as a faint guide where it differs, its handles on
    /// it; zoomed out until the steps blur, it alone is drawn.
    fn draw_zone_pixels(
        &self,
        ui: &egui::Ui,
        idx: usize,
        reg: Rect,
        r: Rect,
        coord_area: Rect,
        clip_rect: Rect,
    ) {
        let painter = ui.painter_at(clip_rect);
        let (col, dash) = self.zone_style(idx);
        let stroke = Stroke::new(1.5_f32, col);
        let rect = |r: Rect| {
            vec![
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ]
        };
        let size = self.disp_size(idx);
        let zone = self.zone_at(idx, reg, self.frame_disp(idx));
        let steps_blur = self.view_ref(idx).zoom < MIN_STEP_ZOOM;
        if self.is_surface(idx) || (!zone.is_plain() && steps_blur) {
            add_dashed(&painter, rect(r), true, stroke, dash);
            return;
        }
        let ring: Vec<Pos2> = zone
            .outline(size)
            .into_iter()
            .map(|p| self.rot_img_to_screen(idx, p.to_vec2(), coord_area))
            .collect();
        if ring.is_empty() {
            add_dashed(&painter, rect(r), true, stroke, dash);
            return;
        }
        if !zone.orient.is_identity() {
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0_f32, col.gamma_multiply(0.35)),
                egui::StrokeKind::Middle,
            );
        }
        add_dashed(&painter, ring, true, stroke, dash);
    }

    /// The zone's outline style on pane `idx`: its probe's line on the
    /// Over time graph.
    fn zone_style(&self, idx: usize) -> (Color32, Dash) {
        match self.probes.zone {
            Some(n) => self.probe_style(n, idx),
            None => (REGION_COL, Dash::Solid),
        }
    }

    /// Track the right-button drag (or the Zone tool's left one) with simple
    /// edge detection on the button: start on the pane under the cursor, follow while held, finalize
    /// on release. A near-zero drag clears the region instead.
    fn region_input(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        hit_rect: Rect,
        hovered: bool,
    ) {
        if self.export.selecting {
            return; // the export-region drag owns the pointer
        }
        // Shift + right-drag is the intensity-profile line, not a stats region;
        // leave the pointer to `line_input` unless a stats drag is already going.
        // A profile drag in flight keeps the pointer even if shift is let go
        // mid-drag — otherwise releasing shift before the button would start a
        // region right on top of the line being drawn.
        if self.region_sel.pane.is_none()
            && ((ctx.input(|i| i.modifiers.shift) && self.tool_start.is_none())
                || self.line_sel.grab.is_some())
        {
            return;
        }
        // Ctrl + right-click pins the pixel under it as the pixel probe (as the
        // Pin pixel key does), and never starts or clears a zone.
        if self.region_sel.pane.is_none()
            && self.tool_start.is_none()
            && ctx.input(|i| i.modifiers.ctrl)
        {
            if hovered && ctx.input(|i| i.pointer.button_pressed(PointerButton::Secondary)) {
                self.pin_under_cursor();
            }
            return;
        }
        let left = self.tool_start.filter(|_| self.tool == Tool::Zone);
        let (down, pos) = match (self.region_sel.pane, left) {
            // The Zone tool's left-drag, from where it was pressed.
            (None, Some(p)) => {
                self.region_sel.button = PointerButton::Primary;
                (true, Some(p))
            }
            (None, None) => {
                self.region_sel.button = PointerButton::Secondary;
                ctx.input(|i| (i.pointer.secondary_down(), i.pointer.interact_pos()))
            }
            (Some(_), _) => {
                let b = self.region_sel.button;
                ctx.input(|i| (i.pointer.button_down(b), i.pointer.interact_pos()))
            }
        };
        match self.region_sel.pane {
            None => {
                if down && hovered {
                    if let Some(p) = pos {
                        if hit_rect.contains(p) {
                            self.region_sel.pane = Some(idx);
                            self.region_sel.start = Some(p);
                            self.region_sel.now = Some(p);
                            self.region_sel.area = coord_area;
                        }
                    }
                }
            }
            Some(sel) if sel == idx => {
                if down {
                    if let Some(p) = pos {
                        self.region_sel.now = Some(p);
                    }
                } else {
                    self.finalize_region(idx);
                }
            }
            _ => {}
        }
    }

    /// Convert the finished right-drag into an image-space region, using the
    /// pane's view and stored coordinate area. A near-zero drag is a click:
    /// on the zone, it opens the zone's menu.
    fn finalize_region(&mut self, idx: usize) {
        let start = self.region_sel.start.take();
        let now = self.region_sel.now.take();
        let area = self.region_sel.area;
        self.region_sel.pane = None;
        let (Some(s), Some(n)) = (start, now) else {
            return;
        };
        if (s - n).length() < MIN_DRAG_PX {
            if let Some(reg) = self.stats_region {
                let v = self.view_ref(idx);
                let on = Rect::from_two_pos(
                    v.img_to_screen(reg.min.to_vec2(), area),
                    v.img_to_screen(reg.max.to_vec2(), area),
                )
                .expand(LINE_HANDLE);
                if on.contains(s) {
                    self.open_probe_menu(s, crate::app::probes::MenuOn::Zone);
                }
            }
            return;
        }
        self.zone_zoom = Default::default(); // another zone, other values
        self.probes.expect_zone(false); // a drawing is a new probe
                                        // Same viewer-aligned release conversion as the export crop.
        self.set_stats_region(self.select_region_bounds(idx, Rect::from_two_pos(s, n), area));
    }

    /// Pane `idx` shows a mask (no statistics of its own: no chip, no row).
    fn zone_mask(&self, idx: usize) -> bool {
        let p = &self.panes[idx];
        p.media.is_mask()
            || p.media
                .resident(self.frame_disp(idx))
                .is_some_and(|f| f.is_mask())
    }

    /// Select media `idx` from the zone UI (its chip or its table row): it
    /// becomes `current`, and so the panel's reference.
    pub(in crate::app) fn pick_zone_media(&mut self, idx: usize) {
        self.focus_media(idx);
    }

    /// The table's rows: every shown, non-mask media whose frame the zone
    /// covers, in pane order.
    fn zone_rows(&mut self) -> Vec<ZoneRow> {
        let mut rows = Vec::new();
        for idx in self.visible_indices() {
            if self.zone_mask(idx) {
                continue;
            }
            self.ensure_region_stats(idx);
            let stats = match self.panes[idx].stats.as_ref() {
                Some(c) => match c.data {
                    Some(z) => Some(z),
                    None => continue, // covers no finite pixel
                },
                None => None,
            };
            rows.push(ZoneRow {
                idx,
                name: self.pane_name(idx),
                color: media_color(idx),
                stats,
            });
        }
        rows
    }

    /// The zone's size, place, pixel count and frame (in the Probe panel).
    pub(in crate::app) fn zone_extent_row(&mut self, ui: &mut egui::Ui) {
        let Some(reg) = self.edit_shown(EditTarget::Stats) else {
            ui.label(egui::RichText::new(t!("probe.no_zone")).color(MUTED));
            return;
        };
        let reference = self.zone_reference();
        let (x, y) = (reg.min.x.floor(), reg.min.y.floor());
        let (w, h) = (reg.max.x.ceil() - x, reg.max.y.ceil() - y);
        let extent = t!(
            "zone.extent",
            w = w as i64,
            h = h as i64,
            x = x as i64,
            y = y as i64,
            count = crate::histo::fmt_count((w.max(0.0) as u64) * (h.max(0.0) as u64)),
            frame = reference.map_or(self.shared_frame, |i| self.frame_disp(i)) + 1,
        );
        ui.label(
            egui::RichText::new(extent)
                .monospace()
                .size(11.0)
                .color(MUTED),
        );
    }

    /// The deltas' reference: the selected media, else the first row's.
    fn zone_reference(&self) -> Option<usize> {
        let shown: Vec<usize> = self.visible_indices();
        shown
            .iter()
            .copied()
            .find(|&i| i == self.current)
            .or(shown.first().copied())
    }

    /// The Probe panel's **Frame** tab on a zone: every media's zone histogram
    /// overlaid on one axis, and the μ / σ / Δμ / Δσ table. Clicking a row
    /// selects that media, which is the deltas' reference (the reference *is*
    /// the selection, so selecting a pane any other way moves it too; when the
    /// selection has no row, the first row stands in).
    pub(in crate::app) fn zone_frame_body(&mut self, ui: &mut egui::Ui) {
        if self.edit_shown(EditTarget::Stats).is_none() {
            ui.label(egui::RichText::new(t!("probe.draw_zone")).color(MUTED));
            return;
        }
        let rows = self.zone_rows();
        let reference = rows
            .iter()
            .find(|r| r.idx == self.current)
            .or(rows.first())
            .map(|r| r.idx);
        let ref_stats = rows
            .iter()
            .find(|r| Some(r.idx) == reference)
            .and_then(|r| r.stats);
        let ready: Vec<(usize, ZoneStats)> = rows
            .iter()
            .filter_map(|r| r.stats.map(|z| (r.idx, z)))
            .collect();
        let integer = ready.iter().all(|(_, z)| z.integer);
        let axis = ZoneAxis::union(ready.iter().map(|(_, z)| (z.min, z.max)), integer);
        // Zoomed, the plot is cut from finer bins, counted once: zooming and
        // panning further scan nothing.
        let mut zoom = self.zone_zoom;
        let axis = axis.map(|a| if zoom.zoomed() { a.fine(integer) } else { a });
        let mut series: Vec<(usize, Vec<u64>)> = Vec::new();
        if let Some(axis) = &axis {
            for &(idx, _) in &ready {
                self.ensure_zone_hist(idx, axis);
                if let Some(h) = self.panes[idx]
                    .zone_hist
                    .as_ref()
                    .filter(|h| h.key.2 == axis.key())
                {
                    series.push((idx, h.bins.clone()));
                }
            }
        }
        // Until every media's histogram on this axis has landed (the next
        // frame's, playing), the last whole set stays up.
        let (axis, series) = match (&axis, &self.zone_plot_held) {
            (Some(a), _) if !ready.is_empty() && series.len() == ready.len() => {
                self.zone_plot_held = Some((*a, series.clone()));
                (axis, series)
            }
            (_, Some((a, held))) if !ready.is_empty() => {
                let held = held
                    .iter()
                    .filter(|(i, _)| ready.iter().any(|(r, _)| r == i))
                    .cloned()
                    .collect();
                (Some(*a), held)
            }
            _ => (axis, series),
        };
        let table: Vec<MediaRow> = rows
            .iter()
            .map(|r| {
                let selected = Some(r.idx) == reference;
                MediaRow {
                    idx: r.idx,
                    name: r.name.clone(),
                    color: r.color,
                    cells: zone_cells(r.stats, selected, ref_stats),
                    selected,
                }
            })
            .collect();
        let cols = MediaColumns {
            heads: [
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("zone.dmu").into_owned(),
                t!("zone.dsigma").into_owned(),
            ],
            widths: [46.0, 42.0, 42.0, 42.0],
            muted_from: 2,
        };
        let table_h = media_table_height(table.len());
        let log = self.zone_log;

        let w = ui.available_width();
        // A hovered table row singles its media's line out.
        let hovered = media_table_hovered(ui);
        let refs: Vec<(Color32, &[u64])> = series
            .iter()
            .map(|(i, b)| (media_color(*i), b.as_slice()))
            .collect();
        // The reference (the selected media) draws over the rest.
        let selected = series.iter().position(|(i, _)| Some(*i) == reference);
        let focus = series.iter().position(|(i, _)| Some(*i) == hovered);
        match &axis {
            Some(axis) => {
                ui.spacing_mut().item_spacing.y = 4.0;
                // Labels (13 + 4), then 10 to the table.
                let plot_h = (ui.available_height() - 27.0 - table_h).max(PANEL_PLOT_H);
                let dax = draw_zone_plot(
                    ui,
                    Vec2::new(w, plot_h),
                    axis,
                    &refs,
                    selected,
                    focus,
                    log,
                    integer,
                    &mut zoom,
                );
                // Zoomed close, whole labels would repeat.
                let whole = integer && (!zoom.zoomed() || dax.max - dax.min >= 16.0);
                value_labels(ui, w, dax, 5, |v| fmt_value(v, whole));
                ui.spacing_mut().item_spacing.y = 10.0;
            }
            None => {
                ui.label(egui::RichText::new(t!("lut.no_data")).color(MUTED));
            }
        }
        let pick = media_table(ui, w, &cols, &table);
        self.zone_zoom = zoom;
        if let Some(i) = pick {
            self.pick_zone_media(i);
        }
    }
}

/// A row's four numbers: μ, σ, then Δμ, Δσ against the reference (dashes on
/// the reference itself, and wherever a side has no statistics yet).
fn zone_cells(z: Option<ZoneStats>, is_ref: bool, r: Option<ZoneStats>) -> [String; 4] {
    let dash = || "—".to_owned();
    let Some(z) = z else {
        return [dash(), dash(), dash(), dash()];
    };
    let (dm, ds) = match r.filter(|_| !is_ref) {
        Some(r) => (
            fmt_delta(z.mean - r.mean, z.integer),
            fmt_delta(z.std - r.std, z.integer),
        ),
        None => (dash(), dash()),
    };
    [
        fmt_value(z.mean as f32, z.integer),
        fmt_value(z.std as f32, z.integer),
        dm,
        ds,
    ]
}

/// A crosshair round zone `full` (on screen), its arms off the zone by a gap:
/// a pinned pixel stays findable however far out the view is zoomed. Returns
/// the box the arms span, which the chip hangs under.
fn draw_brackets(painter: &egui::Painter, full: Rect, col: Color32) {
    let arm = BRACKET_ARM.min(full.width() / 3.0).min(full.height() / 3.0);
    let stroke = Stroke::new(BRACKET_W, col);
    let (l, t, r, b) = (full.left(), full.top(), full.right(), full.bottom());
    for (corner, dx, dy) in [
        (Pos2::new(l, t), 1.0, 1.0),
        (Pos2::new(r, t), -1.0, 1.0),
        (Pos2::new(r, b), -1.0, -1.0),
        (Pos2::new(l, b), 1.0, -1.0),
    ] {
        painter.add(egui::Shape::line(
            vec![
                corner + Vec2::new(0.0, dy * arm),
                corner,
                corner + Vec2::new(dx * arm, 0.0),
            ],
            stroke,
        ));
    }
}

/// A crosshair round a zone too small to see on screen (`full`), in `col`
/// (its pane's media colour, or its probe's).
pub(in crate::app) fn draw_zone_marker(painter: &egui::Painter, full: Rect, col: Color32) {
    if full.width() >= MARKER_BELOW && full.height() >= MARKER_BELOW {
        return;
    }
    let c = full.center();
    let gap = full.width().max(full.height()) / 2.0 + 3.0;
    let reach = gap + MARKER_ARM;
    let arms = [
        Vec2::new(0.0, -1.0),
        Vec2::new(0.0, 1.0),
        Vec2::new(-1.0, 0.0),
        Vec2::new(1.0, 0.0),
    ];
    let dark = Color32::from_black_alpha(160);
    for (w, col) in [(3.5_f32, dark), (1.5_f32, col)] {
        for d in arms {
            painter.line_segment([c + d * gap, c + d * reach], Stroke::new(w, col));
        }
    }
}
